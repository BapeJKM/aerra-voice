#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    {
        let mut args = std::env::args().skip(1);
        let first = args.next();
        if let Some(origin) = first.as_deref().filter(|v| v.starts_with("chrome-extension://")) {
            let _ = aerra_voice::tab_audio::host(origin);
            return;
        }
        if first.as_deref() == Some(aerra_voice::engines::GPU_PROBE_ARGUMENT) {
            if aerra_voice::engines::run_gpu_probe().is_err() {
                std::process::exit(1);
            }
            return;
        }
        if first.as_deref() == Some(aerra_voice::engines::LOCAL_WORKER_ARGUMENT) {
            if let (Some(models), Some(gpu)) =
                (args.next(), args.next().and_then(|gpu| gpu.parse().ok()))
            {
                let _ = aerra_voice::engines::run_local_worker(models.into(), Some(gpu));
            }
            return;
        }
        if first.as_deref() == Some(aerra_voice::ducking::GUARD_ARGUMENT) {
            if let Some(pid) = args.next().and_then(|pid| pid.parse().ok()) {
                let _ = aerra_voice::ducking::run_guard(pid);
            }
            return;
        }
    }
    aerra_voice::desktop::run();
}
