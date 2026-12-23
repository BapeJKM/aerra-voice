pub mod audio;
#[cfg(all(windows, feature = "desktop"))]
pub mod app_audio;
#[cfg(all(windows, feature = "desktop"))]
pub mod tab_audio;
#[cfg(feature = "desktop")]
pub mod desktop;
#[cfg(target_os = "macos")]
#[path = "mac/ducking.rs"]
pub mod ducking;
#[cfg(windows)]
pub mod ducking;
pub mod engines;
pub mod eta;
pub mod fillers;
pub mod history;
pub mod hotkey;
#[cfg(target_os = "macos")]
#[path = "mac/inject.rs"]
pub mod inject;
#[cfg(windows)]
pub mod inject;
pub mod models;
pub mod postprocess;
pub mod prompt_action;
pub mod secrets;
pub mod selection;
pub mod settings;
pub mod translate;
