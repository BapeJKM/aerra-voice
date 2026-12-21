#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref() == Some(std::ffi::OsStr::new("--whisper-avx-level")) {
        // Check the linked ggml kernels, not the build machine's CPUID flags.
        let info = whisper_rs::SystemInfo::default();
        std::process::exit(if info.avx2 { 2 } else { i32::from(info.avx) });
    }
    if first.is_some_and(|arg| arg == aerra_voice::engines::LOCAL_WORKER_ARGUMENT) {
        if let Some(models) = args.next() {
            let _ = aerra_voice::engines::run_local_worker(
                models.into(),
                args.next().and_then(|v| v.to_str()?.parse().ok()),
            );
        }
    }
}
