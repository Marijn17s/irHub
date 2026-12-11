//! The global keyboard shortcuts handler

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

pub struct Hotkey {
    manager: GlobalHotKeyManager,
    hotkey: HotKey,
}

impl Hotkey {
    /// Register Ctrl+Shift+I on UI thread
    pub fn register(on_press: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let manager = GlobalHotKeyManager::new()
            .map_err(|e| tracing::error!("Error registering global hotkey: {e}"))
            .ok()?;
        let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyI);
        if let Err(e) = manager.register(hotkey) {
            tracing::warn!(
                "Failed to register global hotkey - it may already be in use by another application: {e}"
            );
            return None;
        }
        let id = hotkey.id();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.id == id && event.state == HotKeyState::Pressed {
                on_press();
            }
        }));
        tracing::info!("Global hotkey registered successfully (Ctrl+Shift+I)");
        Some(Self { manager, hotkey })
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        GlobalHotKeyEvent::set_event_handler(None::<fn(GlobalHotKeyEvent)>);
        match self.manager.unregister(self.hotkey) {
            Ok(()) => tracing::info!("Global hotkey unregistered successfully"),
            Err(e) => tracing::warn!("Failed to unregister global hotkey: {e}"),
        }
    }
}
