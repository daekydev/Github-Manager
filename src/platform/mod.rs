//! Small platform layer: browser launching and private state storage.

#[cfg(target_os = "android")]
mod android;
#[cfg(not(target_os = "android"))]
mod desktop;

#[cfg(target_os = "android")]
pub use android::{load_state, open_url, save_state};
#[cfg(not(target_os = "android"))]
pub use desktop::{load_state, open_url, save_state};
