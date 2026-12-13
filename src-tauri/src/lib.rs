pub mod audio;
#[cfg(feature = "desktop")]
pub mod desktop;
#[cfg(windows)]
pub mod ducking;
pub mod engines;
pub mod eta;
pub mod history;
pub mod hotkey;
#[cfg(windows)]
pub mod inject;
pub mod models;
pub mod postprocess;
pub mod secrets;
pub mod settings;
