fn main() {
    #[cfg(feature = "desktop")]
    println!("cargo:rerun-if-changed=icons/icon.ico");
    #[cfg(all(windows, target_env = "msvc", feature = "vulkan"))]
    {
        println!("cargo:rustc-link-lib=delayimp");
        println!("cargo:rustc-link-arg=/DELAYLOAD:vulkan-1.dll");
    }
    #[cfg(feature = "desktop")]
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "get_settings",
            "update_settings",
            "get_status",
            "list_microphones",
            "start_mic_test",
            "stop_mic_test",
            "list_models",
            "list_cloud_models",
            "get_cleanup_prompts",
            "list_cleanup_models",
            "download_model",
            "cancel_download",
            "delete_model",
            "has_api_key",
            "set_api_key",
            "delete_api_key",
            "check_api_key",
            "capture_hotkey",
            "capture_key",
            "cancel_capture",
            "get_history",
            "delete_history_item",
            "clear_history",
            "get_stats",
            "copy_text",
            "start_dictation",
            "lock_dictation",
            "stop_dictation",
            "cancel_dictation",
            "set_pill_interactive",
            "open_main_window",
            "check_update",
            "install_update",
        ]),
    ))
    .expect("Tauri build configuration");
}
