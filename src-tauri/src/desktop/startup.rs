//! Start with Windows, for both kinds of installation.
//!
//! The installer build writes the usual Run key through the autostart plugin. In the Microsoft
//! Store package that key lands in the package's private registry and Windows never reads it.
//! There the app has the startup task of its manifest (`msix/AppxManifest.xml`) instead.
use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;

pub fn set(app: &AppHandle, on: bool) -> Result<(), &'static str> {
    #[cfg(windows)]
    if packaged() {
        return package::set(on);
    }
    let run_key = app.autolaunch();
    if on { run_key.enable() } else { run_key.disable() }.map_err(|_| "autostart_failed")
}

/// True when this executable belongs to an installed package. The identity of the process alone
/// is not enough: a program started from another packaged app inherits the identity of that app.
#[cfg(windows)]
pub fn packaged() -> bool {
    static PACKAGED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PACKAGED.get_or_init(|| {
        let Some(package) = package::path() else {
            return false;
        };
        std::env::current_exe().is_ok_and(|exe| package::owns(&package, &exe))
    })
}
#[cfg(not(windows))]
pub fn packaged() -> bool {
    false
}

/// Windows lets the user switch the task in Settings or Task Manager. Returns the value the
/// setting has to take so that the switch in the app tells the truth, or None to leave it.
#[cfg(windows)]
pub fn sync(wanted: bool) -> Option<bool> {
    packaged().then(|| package::sync(wanted)).flatten()
}

#[cfg(windows)]
mod package {
    use std::{
        path::{Path, PathBuf},
        sync::mpsc,
        thread,
        time::Duration,
    };
    use windows::ApplicationModel::{StartupTask, StartupTaskState};
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackagePath;

    /// `TaskId` in `msix/AppxManifest.xml`.
    pub const TASK: &str = "AerraVoiceStartup";

    pub fn path() -> Option<PathBuf> {
        let mut size = 0;
        // Without a package this fails and leaves the size at zero.
        unsafe { GetCurrentPackagePath(&mut size, std::ptr::null_mut()) };
        let mut text = vec![0u16; size as usize];
        if text.is_empty() || unsafe { GetCurrentPackagePath(&mut size, text.as_mut_ptr()) } != 0 {
            return None;
        }
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        Some(String::from_utf16_lossy(&text[..end]).into())
    }

    pub fn owns(package: &Path, exe: &Path) -> bool {
        let lower = |path: &Path| {
            let text = path.to_string_lossy().to_lowercase();
            PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
        };
        !package.as_os_str().is_empty() && lower(exe).starts_with(lower(package))
    }

    /// WinRT calls block, and commands may run on the window thread: use a thread of our own and
    /// never wait forever.
    fn with_task<T: Send + 'static>(
        run: impl FnOnce(StartupTask) -> windows_core::Result<T> + Send + 'static,
    ) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = StartupTask::GetAsync(&TASK.into())
                .and_then(|task| task.join())
                .and_then(run);
            let _ = tx.send(result);
        });
        rx.recv_timeout(Duration::from_secs(5)).ok()?.ok()
    }

    pub fn set(on: bool) -> Result<(), &'static str> {
        let state = with_task(move |task| {
            if on {
                task.RequestEnableAsync()?.join()
            } else {
                task.Disable()?;
                task.State()
            }
        })
        .ok_or("autostart_failed")?;
        outcome(on, state)
    }

    pub fn outcome(on: bool, state: StartupTaskState) -> Result<(), &'static str> {
        if enabled(state) == on {
            Ok(())
        } else if on && state == StartupTaskState::DisabledByPolicy {
            // The system allows no Store app to start with Windows: the Startup page is no help.
            Err("autostart_policy")
        } else if on {
            // Switched off in Windows itself: only the user can switch it on again, there.
            Err("autostart_blocked")
        } else {
            Err("autostart_failed")
        }
    }

    pub fn sync(wanted: bool) -> Option<bool> {
        let state = with_task(|task| task.State())?;
        if wanted && state == StartupTaskState::Disabled {
            // The setting came from the installer build: carry it over.
            return set(true).err().map(|_| false);
        }
        (enabled(state) != wanted).then_some(!wanted)
    }

    fn enabled(state: StartupTaskState) -> bool {
        state == StartupTaskState::Enabled || state == StartupTaskState::EnabledByPolicy
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_its_own_package_counts() {
            let package = Path::new(r"C:\Program Files\WindowsApps\Aerra.Voice_1.1.30.0_x64__abc");
            assert!(owns(package, Path::new(r"\\?\C:\Program Files\windowsapps\aerra.voice_1.1.30.0_x64__ABC\aerra-voice.exe")));
            assert!(!owns(package, Path::new(r"C:\Users\me\AppData\Local\Aerra Voice\aerra-voice.exe")));
            assert!(!owns(package, Path::new(r"C:\Program Files\WindowsApps\Aerra.Voice_1.1.30.0_x64__abcd\aerra-voice.exe")));
            assert!(!owns(Path::new(""), Path::new(r"C:\aerra-voice.exe")));
        }

        #[test]
        fn a_test_run_is_not_the_store_package() {
            assert!(!super::super::packaged());
            assert_eq!(super::super::sync(true), None);
        }

        #[test]
        fn a_task_switched_off_in_windows_is_named() {
            assert_eq!(outcome(true, StartupTaskState::Enabled), Ok(()));
            assert_eq!(outcome(true, StartupTaskState::DisabledByUser), Err("autostart_blocked"));
            assert_eq!(outcome(true, StartupTaskState::DisabledByPolicy), Err("autostart_policy"));
            assert_eq!(outcome(false, StartupTaskState::Disabled), Ok(()));
            assert_eq!(outcome(false, StartupTaskState::DisabledByUser), Ok(()));
            assert_eq!(outcome(false, StartupTaskState::EnabledByPolicy), Err("autostart_failed"));
        }

        #[test]
        fn the_manifest_declares_this_task() {
            let manifest = include_str!("../../msix/AppxManifest.xml");
            assert!(manifest.contains(&format!("TaskId=\"{TASK}\"")));
            assert!(manifest.contains("uap10:Parameters=\"--background\""));
        }
    }
}
