fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=src/mac/native.m");
        let out = std::env::var("OUT_DIR").unwrap();
        let obj = format!("{out}/native.o");
        assert!(std::process::Command::new("clang")
            .args([
                "-fobjc-arc",
                "-fblocks",
                "-c",
                "src/mac/native.m",
                "-o",
                &obj
            ])
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("ar")
            .args(["rcs", &format!("{out}/libavnative.a"), &obj])
            .status()
            .unwrap()
            .success());
        println!("cargo:rustc-link-search=native={out}");
        println!("cargo:rustc-link-lib=static=avnative");
        for framework in [
            "AppKit",
            "ApplicationServices",
            "CoreAudio",
            "AVFoundation",
            "Metal",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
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
            "caption_status",
            "caption_keep",
            "caption_log",
            "study_languages",
            "study_translate",
            "study_words",
            "speak_caption",
            "list_caption_apps",
            "start_captions",
            "toggle_captions",
            "control_captions",
            "caption_layout",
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
            "reopen_translation",
            "corrections",
            "get_history",
            "delete_history_item",
            "clear_history",
            "translation_cache_size",
            "clear_translation_cache",
            "get_stats",
            "copy_text",
            "start_dictation",
            "lock_dictation",
            "stop_dictation",
            "cancel_dictation",
            "set_pill_interactive",
            "open_main_window",
            "open_link",
            "quick_dictation",
            "check_update",
            "install_update",
            "list_translate_languages",
            "replace_with_translation",
            "close_bubble",
            "list_speech_models",
            "set_default_voice",
            "speak_text",
            "quick_translate",
            "quick_translate_part",
            "stop_quick_translation",
            "quick_estimate",
            "keep_quick_translation",
            "quick_layout_suggest",
            "quick_layout_applied",
            "lookup_term",
            "alternatives_available",
            "translation_options",
            "ipa_text",
            "close_quick",
        ]),
    ))
    .expect("Tauri build configuration");
}
