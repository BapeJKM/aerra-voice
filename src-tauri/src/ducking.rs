use std::{
    io::{self, BufRead, Write},
    os::windows::process::CommandExt,
    process::{Child, ChildStdin, Command, Stdio},
    ptr,
};
use windows::{
    core::Interface,
    Win32::{
        Media::Audio::{
            eMultimedia, eRender, AudioSessionStateActive, IAudioSessionControl2,
            IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        },
    },
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub const GUARD_ARGUMENT: &str = "--ducking-guard";

pub struct Guard {
    pipe: Option<ChildStdin>,
    process: Child,
}

impl Guard {
    pub fn spawn() -> io::Result<Self> {
        let mut process = Command::new(std::env::current_exe()?)
            .env_remove(crate::settings::Provider::Openrouter.env_var())
            .arg(GUARD_ARGUMENT)
            .arg(std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(Self {
            pipe: process.stdin.take(),
            process,
        })
    }

    pub fn duck(&mut self, level: f32) {
        if let Some(pipe) = &mut self.pipe {
            let _ = writeln!(pipe, "{level}");
        }
    }

    pub fn restore(&mut self) {
        if let Some(pipe) = &mut self.pipe {
            let _ = writeln!(pipe, "restore");
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.pipe.take();
        let _ = self.process.try_wait();
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

#[derive(Default)]
struct Volumes(Vec<(ISimpleAudioVolume, f32)>);

impl Volumes {
    fn restore(&mut self) {
        for (volume, previous) in self.0.drain(..) {
            unsafe {
                let _ = volume.SetMasterVolume(previous, ptr::null());
            }
        }
    }

    fn duck(&mut self, parent: u32, level: f32) -> windows::core::Result<()> {
        self.restore();
        unsafe {
            let device: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let endpoint = device.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let manager: IAudioSessionManager2 = endpoint.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for index in 0..sessions.GetCount()? {
                let Ok(session) = sessions.GetSession(index) else {
                    continue;
                };
                let Ok(control) = session.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let Ok(pid) = control.GetProcessId() else {
                    continue;
                };
                if pid == 0
                    || pid == parent
                    || pid == std::process::id()
                    || session.GetState().ok() != Some(AudioSessionStateActive)
                {
                    continue;
                }
                let Ok(volume) = session.cast::<ISimpleAudioVolume>() else {
                    continue;
                };
                let Ok(previous) = volume.GetMasterVolume() else {
                    continue;
                };
                if previous > level && volume.SetMasterVolume(level, ptr::null()).is_ok() {
                    self.0.push((volume, previous));
                }
            }
        }
        Ok(())
    }
}

impl Drop for Volumes {
    fn drop(&mut self) {
        self.restore();
    }
}

pub fn run_guard(parent: u32) -> windows::core::Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let _apartment = Apartment;
    let mut volumes = Volumes::default();
    // The parent owns the only write end. Windows closes it if the app exits or crashes.
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        if line == "restore" {
            volumes.restore();
        } else if let Ok(level) = line.parse::<f32>() {
            if (0.0..=1.0).contains(&level) {
                let _ = volumes.duck(parent, level);
            }
        }
    }
    Ok(())
}
