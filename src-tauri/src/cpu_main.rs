#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_some_and(|arg| arg == aerra_voice::engines::LOCAL_WORKER_ARGUMENT)
    {
        if let Some(models) = args.next() {
            let _ = aerra_voice::engines::run_local_worker(
                models.into(),
                args.next().and_then(|v| v.to_str()?.parse().ok()),
            );
        }
    }
}
