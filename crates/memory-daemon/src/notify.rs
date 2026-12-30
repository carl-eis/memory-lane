//! Notifications of the system, for a chat that needs the user or is done.

use memory_service::chats::Alert;

use crate::host::Clicked;

/// Show one. `clicked` is called when the user clicks it.
pub fn show(alert: Alert, clicked: Clicked) {
    // A thread of its own: on some systems the click is waited for.
    std::thread::spawn(move || {
        if let Err(why) = system::show(&alert, clicked) {
            eprintln!("a notification could not be shown: {why}");
        }
    });
}

#[cfg(windows)]
mod system {
    use std::sync::Once;

    use tauri_winrt_notification::Toast;

    use super::{Alert, Clicked};

    /// Who the notifications are from, as Windows knows it.
    const ID: &str = "MemoryLane";

    /// Give the id a name and an icon. Without them Windows shows none of its notifications.
    fn register() -> Result<(), String> {
        let icon = std::env::temp_dir().join("memory-lane-notification.png");
        let picture = include_bytes!("../../memory-lane/assets/icon/memory-lane.png");
        let key = windows_registry::CURRENT_USER
            .create(format!(r"Software\Classes\AppUserModelId\{ID}"))
            .map_err(|e| e.to_string())?;
        key.set_string("DisplayName", "Memory Lane")
            .map_err(|e| e.to_string())?;
        if std::fs::write(&icon, picture).is_ok() {
            key.set_string("IconUri", icon.to_string_lossy().as_ref())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn show(alert: &Alert, clicked: Clicked) -> Result<(), String> {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            if let Err(why) = register() {
                eprintln!("notifications have no name: {why}");
            }
        });
        Toast::new(ID)
            .title(&alert.title)
            .text1(&alert.text)
            .on_activated(move |_| {
                clicked();
                Ok(())
            })
            .show()
            .map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
mod system {
    use super::{Alert, Clicked};

    pub fn show(alert: &Alert, clicked: Clicked) -> Result<(), String> {
        let handle = notify_rust::Notification::new()
            .appname("Memory Lane")
            .summary(&alert.title)
            .body(&alert.text)
            .action("default", "Open")
            .show()
            .map_err(|e| e.to_string())?;
        handle.wait_for_action(|action| {
            if action == "default" {
                clicked();
            }
        });
        Ok(())
    }
}
