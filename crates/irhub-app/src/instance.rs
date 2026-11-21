//! Single instance handler

use std::io::{BufRead, BufReader, Write};

use interprocess::local_socket::{GenericNamespaced, ListenerOptions, Stream, prelude::*};
use irhub_platform::{SingleInstance, allow_any_foreground};

fn scope() -> String {
    let Some(dir) = std::env::var_os("IRHUB_DATA_DIR") else {
        return String::new();
    };
    let hash = dir
        .to_string_lossy()
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("_dev{hash:016x}")
}

fn socket_name() -> String {
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    format!("irhub-{user}{}.sock", scope())
}

pub fn acquire_or_notify() -> Option<SingleInstance> {
    if let Some(guard) = SingleInstance::acquire(&scope()) {
        tracing::info!("This is the primary instance. Continuing startup.");
        return Some(guard);
    }
    tracing::info!(
        "Another instance is already running. Notifying the existing instance to restore its window."
    );
    allow_any_foreground();
    let sent = socket_name()
        .to_ns_name::<GenericNamespaced>()
        .and_then(Stream::connect)
        .and_then(|mut s| s.write_all(b"show\n"));
    match sent {
        Ok(()) => tracing::debug!("Show request sent to the existing instance"),
        Err(e) => tracing::warn!("Failed to notify existing instance: {e}"),
    }
    None
}

/// Listen for "show" requests from later launches and run `on_show` on listener thread
pub fn listen(on_show: impl Fn() + Send + 'static) {
    crate::app::spawn_thread("irhub-instance", move || {
        let name = match socket_name().to_ns_name::<GenericNamespaced>() {
            Ok(n) => n,
            Err(e) => return tracing::warn!("Single instance socket name is invalid: {e}"),
        };
        let listener = match ListenerOptions::new()
            .name(name)
            .try_overwrite(true)
            .create_sync()
        {
            Ok(l) => l,
            Err(e) => return tracing::warn!("Single instance socket is unavailable: {e}"),
        };
        tracing::debug!("Listening for show requests from other instances");
        for conn in listener.incoming().flatten() {
            let mut line = String::new();
            if BufReader::new(conn).read_line(&mut line).is_ok() && line.trim() == "show" {
                tracing::info!("Show request received from another instance. Restoring main window.");
                on_show();
            }
        }
    });
}
