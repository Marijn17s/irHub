//! Update with Velopack

use std::rc::Rc;

use irhub_core::domain::Settings;
use slint::ComponentHandle;
use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateInfo, UpdateManager};

use crate::Updater;
use crate::app::{App, post, spawn_thread};

const REPO: &str = "https://github.com/Marijn17s/irHub";

/// Whether pre-releases are offered with current build as fallback
pub fn betas_enabled(settings: &Settings) -> bool {
    settings
        .beta_updates
        .unwrap_or_else(|| env!("IRHUB_VERSION").contains('-'))
}

/// `beta`: also offer pre-releases
fn manager(beta: bool) -> Result<UpdateManager, String> {
    UpdateManager::new(GithubSource::new(REPO, None, beta), None, None).map_err(|e| e.to_string())
}

pub fn wire(app: &Rc<App>) {
    let u = app.window.global::<Updater>();
    u.set_current_version(env!("IRHUB_VERSION").into());
    u.on_later(cb!(app, |app| app.window.global::<Updater>().set_open(false)));
    u.on_install(cb!(app, |app| install(&app)));
    let hub = app.hub();
    hub.on_check_updates(cb!(app, |app| check(&app, true)));
    hub.on_show_update(cb!(app, |app| app.window.global::<Updater>().set_open(true)));
}

/// Checks the feed in the background, manual checks open the dialog when an update is available
pub fn check(app: &Rc<App>, manual: bool) {
    let hub = app.hub();
    hub.set_checking_updates(true);
    hub.set_update_status("Checking for updates…".into());
    let beta = hub.get_beta_updates();
    tracing::info!("Checking for updates.. Manual: {manual}, betas: {beta}");
    spawn_thread("irhub-update-check", move || {
        let result = manager(beta).map(|m| (m.get_current_version_as_string(), m.check_for_updates()));
        post(move |app| {
            let hub = app.hub();
            hub.set_checking_updates(false);
            match result {
                Err(e) => {
                    tracing::info!("irHub is not installed, so it can't update. Aborting update check: {e}");
                    hub.set_can_update(false);
                    hub.set_update_status("".into());
                }
                Ok((_, Err(e))) => {
                    tracing::warn!("Failed to check for updates: {e}");
                    hub.set_can_update(true);
                    hub.set_update_status(format!("Couldn't check for updates: {e}").into());
                }
                Ok((current, Ok(UpdateCheck::UpdateAvailable(info)))) => {
                    tracing::info!(
                        "An update is available. Currently installed version: {current}. New version: {}",
                        info.TargetFullRelease.Version
                    );
                    hub.set_can_update(true);
                    offer(app, *info, manual);
                }
                Ok((current, Ok(_))) => {
                    tracing::info!("Latest application version is installed ({current})");
                    hub.set_can_update(true);
                    hub.set_update_available(false);
                    *app.update.borrow_mut() = None;
                    hub.set_update_status(format!("You're on the latest version ({current}).").into());
                }
            }
        });
    });
}

fn offer(app: &Rc<App>, info: UpdateInfo, open_dialog: bool) {
    let version = info.TargetFullRelease.Version.clone();
    let hub = app.hub();
    hub.set_update_available(true);
    hub.set_update_version(version.as_str().into());
    hub.set_update_status("irHub restarts to install it.".into());
    let u = app.window.global::<Updater>();
    u.set_new_version(version.as_str().into());
    u.set_notes(crate::notes::to_model(&info.TargetFullRelease.NotesMarkdown));
    u.set_progress(-1.0);
    u.set_error("".into());
    *app.update.borrow_mut() = Some(info);
    if open_dialog {
        u.set_open(true);
    } else {
        crate::bridge::toast_local(
            app,
            irhub_core::Level::Info,
            &format!("irHub {version} is available. Open About to update."),
        );
    }
}

fn install(app: &Rc<App>) {
    let Some(info) = app.update.borrow().clone() else {
        return;
    };
    let u = app.window.global::<Updater>();
    u.set_progress(0.0);
    u.set_error("".into());
    let beta = app.hub().get_beta_updates();
    tracing::info!("Downloading {} update..", info.TargetFullRelease.Version);
    spawn_thread("irhub-update", move || {
        let result = (|| -> Result<(), String> {
            let manager = manager(beta)?;
            let (tx, rx) = std::sync::mpsc::channel::<i16>();
            let forward = std::thread::spawn(move || {
                for percent in rx {
                    post(move |app| {
                        app.window
                            .global::<Updater>()
                            .set_progress(f32::from(percent) / 100.0)
                    });
                }
            });
            manager
                .download_updates(&info, Some(tx))
                .map_err(|e| e.to_string())?;
            let _ = forward.join();
            post(|app| app.window.global::<Updater>().set_progress(1.0));
            tracing::info!(
                "Downloaded {} update. Applying it and restarting..",
                info.TargetFullRelease.Version
            );
            manager
                .apply_updates_and_restart(&info)
                .map_err(|e| e.to_string())
        })();
        if let Err(e) = result {
            tracing::error!("Update failed: {e}");
            post(move |app| {
                let u = app.window.global::<Updater>();
                u.set_progress(-1.0);
                u.set_error(format!("The update failed: {e}").into());
            });
        }
    });
}
