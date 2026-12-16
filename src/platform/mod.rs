//! Small platform layer: browser launching, private state storage, clipboard,
//! and background publish notifications.

#[cfg(target_os = "android")]
mod android;
#[cfg(not(target_os = "android"))]
mod desktop;

#[cfg(target_os = "android")]
pub use android::{
    clipboard_get_text, clipboard_set_text, finish_sync_notification, load_state, open_url,
    save_state, start_background_sync, update_sync_notification,
};
#[cfg(not(target_os = "android"))]
pub use desktop::{
    clipboard_get_text, clipboard_set_text, finish_sync_notification, load_state, open_url,
    save_state, start_background_sync, update_sync_notification,
};
