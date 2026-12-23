use serde::Serialize;
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};
#[cfg(windows)]
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

#[derive(Clone, Serialize)]
pub(super) struct Hardware {
    pub gpu: Option<String>,
    // A display adapter name alone does not mean Whisper can use it.
    whisper_gpu: bool,
    vram_mb: usize,
    ram_mb: u64,
    threads: usize,
    editor: &'static str,
    recognition: &'static str,
}

/// Free physical memory in megabytes when so little is left that Windows is swapping.
#[cfg(windows)]
pub(super) fn low_memory() -> Option<u64> {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let read = unsafe { GlobalMemoryStatusEx(&mut mem) } != 0;
    let free = mem.ullAvailPhys >> 20;
    (read && (mem.dwMemoryLoad >= 93 || free < 1024)).then_some(free)
}

#[cfg(not(windows))]
pub(super) fn low_memory() -> Option<u64> { None }

fn recommend(ram: u64, vram: usize, threads: usize) -> (&'static str, &'static str) {
    let speech = if ram >= 6144 && threads >= 4 {
        "parakeet-ultra"
    } else {
        "base"
    };
    // edit-ow-2 kept every negation and number in the cleanup cases (bench/README.md). The 4B model
    // is not measured. By file size it needs about 1.4 GB more video memory: that fits a 6 GB card
    // next to Parakeet, but not next to Whisper Turbo and a busy desktop.
    let editor = if ram >= 15000 && vram >= 7600 {
        "edit-ow-4"
    } else if ram >= 10000 && (threads >= 8 || vram >= 3000) {
        "edit-ow-2"
    } else {
        "edit-ow-08"
    };
    (speech, editor)
}

impl Hardware {
    #[cfg(target_os = "macos")]
    pub fn detect(accelerator: Option<String>) -> Self {
        let ram_mb = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()
            .and_then(|v| String::from_utf8(v.stdout).ok()?.trim().parse::<u64>().ok())
            .unwrap_or_default()
            >> 20;
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let (recognition, editor) = recommend(ram_mb, 0, threads);
        Self {
            whisper_gpu: accelerator.is_some(),
            gpu: accelerator,
            vram_mb: 0,
            ram_mb,
            threads,
            recognition,
            editor,
        }
    }
    #[cfg(windows)]
    pub fn detect(accelerator: Option<String>) -> Self {
        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            GlobalMemoryStatusEx(&mut mem);
        }
        let ram_mb = mem.ullTotalPhys >> 20;
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let mut gpu = accelerator.clone();
        let mut vram_mb = 0;
        if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
            for i in 0.. {
                let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
                    break;
                };
                let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                    continue;
                };
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let name = String::from_utf16_lossy(&desc.Description)
                    .trim_end_matches('\0')
                    .trim()
                    .to_owned();
                let mb = desc.DedicatedVideoMemory >> 20;
                if accelerator
                    .as_ref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(&name))
                {
                    continue;
                }
                if gpu.is_none() || mb >= vram_mb {
                    gpu = Some(name);
                    vram_mb = mb
                }
            }
        }
        let (recognition, editor) = recommend(ram_mb, vram_mb, threads);
        Self {
            gpu,
            whisper_gpu: accelerator.is_some(),
            vram_mb,
            ram_mb,
            threads,
            recognition,
            editor,
        }
    }
}
#[cfg(windows)]
#[test]
fn display_adapter_does_not_override_whisper_probe() {
    assert!(!Hardware::detect(None).whisper_gpu);
    assert!(Hardware::detect(Some("accelerator".into())).whisper_gpu);
}

#[test]
fn recommendations_follow_memory_budget() {
    assert_eq!(recommend(4096, 0, 2), ("base", "edit-ow-08"));
    assert_eq!(recommend(12000, 3000, 8), ("parakeet-ultra", "edit-ow-2"));
    assert_eq!(recommend(16000, 6144, 16), ("parakeet-ultra", "edit-ow-2"));
    assert_eq!(recommend(16000, 8188, 16), ("parakeet-ultra", "edit-ow-4"));
}
