//! Simulator telemetry

use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use irhub_core::ports::SimLink;

enum Control {
    SimRunning(bool),
}

/// Handle to the telemetry thread (dropping it stops the thread)
pub struct IracingLink {
    tx: Sender<Control>,
}

impl SimLink for IracingLink {
    fn set_sim_running(&self, running: bool) {
        let _ = self.tx.send(Control::SimRunning(running));
    }
}

/// Start the telemetry thread
pub fn spawn_iracing(on_connection: impl Fn(bool) + Send + 'static) -> IracingLink {
    let (tx, rx) = unbounded();
    tracing::info!("Starting iRacing SDK telemetry thread");
    let spawned = thread::Builder::new()
        .name("irhub-iracing".into())
        .spawn(move || run(&rx, &on_connection));
    if let Err(e) = spawned {
        tracing::error!("Failed to start the iRacing SDK telemetry thread: {e}");
    }
    IracingLink { tx }
}

/// How often the connection is checked while connected
const CONNECTED_CHECK: Duration = Duration::from_secs(1);
/// How often to retry opening the SDK while the sim runs but isn't serving data yet
const RETRY: Duration = Duration::from_secs(1);

/// Wait up to `timeout` for a control message (returns `false` when the link was dropped)
fn wait(rx: &Receiver<Control>, timeout: Duration, active: &mut bool) -> bool {
    match rx.recv_timeout(timeout) {
        Ok(Control::SimRunning(running)) => {
            *active = running;
            true
        }
        Err(RecvTimeoutError::Timeout) => true,
        Err(RecvTimeoutError::Disconnected) => false,
    }
}

#[cfg(windows)]
fn run(rx: &Receiver<Control>, on_connection: &dyn Fn(bool)) {
    use kerb::{Connection, ReadResult, SimConnection, SimType};

    let mut active = false;
    let mut connected = false;
    let mut conn = None;
    let set = |state: bool, connected: &mut bool| {
        if *connected != state {
            *connected = state;
            tracing::info!(
                "iRacing SDK: {}",
                if state { "Connected" } else { "Disconnected" }
            );
            on_connection(state);
        }
    };

    let mut last_error = String::new();
    loop {
        if !active {
            if conn.take().is_some() {
                tracing::debug!("iRacing simulator closed, releasing the SDK connection");
            }
            set(false, &mut connected);
            match rx.recv() {
                Ok(Control::SimRunning(running)) => active = running,
                Err(_) => return,
            }
            if active {
                tracing::debug!("iRacing simulator is running, connecting to the SDK..");
            }
            continue;
        }
        let Some(sdk) = conn.as_ref() else {
            match SimConnection::connect_to(SimType::IRacing) {
                Ok(Connection::IRacing(c)) => {
                    tracing::debug!("Opened the iRacing SDK, waiting for session data..");
                    last_error.clear();
                    conn = Some(c);
                }
                Ok(_) => {}
                // Retried every second while the sim loads so only changes are logged
                Err(e) => {
                    let e = e.to_string();
                    if e != last_error {
                        tracing::debug!("iRacing SDK is not available yet: {e}");
                        last_error = e;
                    }
                }
            }
            if conn.is_none() && !wait(rx, RETRY, &mut active) {
                return;
            }
            continue;
        };
        match sdk.read_frame(1000) {
            ReadResult::Frame(_) => {
                set(true, &mut connected);
                if !wait(rx, CONNECTED_CHECK, &mut active) {
                    return;
                }
            }
            ReadResult::NotReady => {}
            ReadResult::Disconnected => {
                set(false, &mut connected);
                if !wait(rx, RETRY, &mut active) {
                    return;
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn run(rx: &Receiver<Control>, _on_connection: &dyn Fn(bool)) {
    let mut active = false;
    while wait(rx, Duration::from_secs(3600), &mut active) {}
}
