use aerra_voice::settings::{Provider, Settings, SettingsStore};
use serde_json::json;
use std::{cell::RefCell, fs};

#[test]
fn merges_nested_patch_and_persists_only_valid_settings() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();

    let settings = store.update(json!({"gain": {"mode": "manual"}})).unwrap();
    assert_eq!(settings.gain.manual_db, 20.0);
    assert!(store.update(json!({"gain": {"manual_db": 41}})).is_err());
    assert!(store
        .update(json!({"hotkey": {"keys": ["ctrl_r", "ctrl_r"]}}))
        .is_err());
    assert!(store
        .update(json!({"groq_api_key": "must-not-persist"}))
        .is_err());
    assert_eq!(store.get(), &settings);

    let reopened = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
    assert_eq!(reopened.get(), &settings);
}

#[test]
fn lock_key_has_a_platform_default_and_is_independent_of_dictation_and_escape() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("settings.json"),
        r#"{"hotkey":{"keys":["t","c"],"mode":"ptt"}}"#,
    )
    .unwrap();
    let mut store = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
    // This file predates the lock key, so it keeps Up.
    assert_eq!(store.get().hotkey.lock_key, "up");
    for invalid in ["esc", "t", "c", "unknown"] {
        assert!(store
            .update(json!({"hotkey":{"lock_key":invalid}}))
            .is_err());
    }
    store.update(json!({"hotkey":{"lock_key":"f8"}})).unwrap();
    assert!(store.update(json!({"hotkey":{"keys":["f8"]}})).is_err());
    let saved = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
    assert_eq!(saved.get().hotkey.lock_key, "f8");
    assert_eq!(saved.get().hotkey.keys, ["t", "c"]);
}

#[test]
fn migrates_legacy_shapes_and_scrubs_secrets_after_storing_them() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("legacy.json");
    let new = dir.path().join("new");
    let data = json!({
        "device": "cuda",
        "gain": {"mode": "off"},
        "hotkey": {"key": "alt_gr", "mode": "toggle"},
        "basic_cleanup": {"enabled": false},
        "dictionary": [{"term": "Deepgram", "variants": ["Dipgram"]}],
        "engine": "groq",
        "groq_model": "whisper-large-v3",
        "groq_api_key": "legacy-only",
        "openrouter_api_key": "fixture",
        "ai_cleanup": {"enabled": true, "provider": "groq"},
        "other_legacy_value": 1
    });
    fs::write(&old, serde_json::to_vec(&data).unwrap()).unwrap();

    assert!(SettingsStore::open(&new, Some(&old), |_, _| Err("store unavailable")).is_err());
    assert_eq!(fs::read_to_string(&old).unwrap(), data.to_string());
    let moved = RefCell::new(Vec::new());
    let store = SettingsStore::open(&new, Some(&old), |provider, key| {
        moved.borrow_mut().push((provider, key.to_owned()));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        &*moved.borrow(),
        &[(Provider::Openrouter, "fixture".into())]
    );
    let settings = serde_json::to_value(store.get()).unwrap();
    assert_eq!(settings["device"], "gpu");
    assert_eq!(settings["engine"], "openrouter");
    assert_eq!(settings["cloud_model"], "openai/whisper-large-v3");
    assert_eq!(
        settings["ai_cleanup"],
        json!({"enabled": true, "model": "~openai/gpt-luna-latest", "local_model": null, "prompt":null})
    );
    assert_eq!(settings["hotkey"]["keys"], json!(["alt_r"]));
    // Right Alt no longer clashes with a translation default, so those stay as shipped.
    assert_eq!(settings["translate"]["dictate_hotkey"], serde_json::to_value(Settings::default().translate.dictate_hotkey).unwrap());
    assert_eq!(
        settings["gain"],
        json!({"mode": "manual", "manual_db": 0.0})
    );
    assert_eq!(settings["basic_cleanup"], false);
    assert_eq!(settings["dictionary"], json!(["Deepgram"]));
    assert_eq!(store.dictionary_variants()["Deepgram"], ["Dipgram"]);
    assert!(!fs::read_to_string(&old).unwrap().contains("fixture"));
    assert!(fs::read_to_string(&old).unwrap().contains("legacy-only"));

    fs::write(&old, "{}").unwrap();
    let reopened = SettingsStore::open(&new, Some(&old), |_, _| unreachable!()).unwrap();
    assert_eq!(reopened.get(), store.get());
}

#[test]
fn damaged_settings_keep_original_and_valid_fields() {
    for data in [r#"{"language":"uk","preroll_ms":9999}"#, "{"] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("settings.json"), data).unwrap();
        let mut store = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
        assert!(store.recovered);
        if data.len() > 1 {
            assert_eq!(store.get().language, "uk");
        }
        store.update(json!({"basic_cleanup":false})).unwrap();
        assert!(fs::read_dir(dir.path()).unwrap().flatten().any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with("settings-recovery-")
            && fs::read_to_string(e.path()).unwrap() == data));
    }
}

#[test]
fn damaged_pre_translation_profile_keeps_its_dictation_key() {
    let dir = tempfile::tempdir().unwrap();
    let data = json!({"hotkey":{"keys":["alt_r"]},"theme":"bad"});
    fs::write(dir.path().join("settings.json"), data.to_string()).unwrap();
    let store = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
    assert!(store.recovered);
    assert_eq!(store.get().hotkey.keys, ["alt_r"]);
    assert_eq!(store.get().translate.dictate_hotkey, Settings::default().translate.dictate_hotkey);
}

#[test]
fn existing_profile_never_reimports_a_deleted_key() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("legacy.json");
    SettingsStore::open(dir.path(), Some(&old), |_, _| unreachable!()).unwrap();
    fs::write(&old, r#"{"openrouter_api_key":"synthetic"}"#).unwrap();
    SettingsStore::open(dir.path(), Some(&old), |_, _| panic!("unexpected import")).unwrap();
}

#[test]
fn editor_prompt_persists_and_resets_without_losing_basic_cleanup_preference() {
    let dir = tempfile::tempdir().unwrap();
    let open = || SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
    for previous in [true, false] {
        let mut s = open();
        s.update(json!({"basic_cleanup": previous,"ai_cleanup":{"enabled":true,"prompt":"Keep names.\nPreserve punctuation."}})).unwrap();
        let mut loaded = open();
        assert_eq!(
            loaded.get().ai_cleanup.prompt.as_deref(),
            Some("Keep names.\nPreserve punctuation.")
        );
        assert!(!loaded.get().basic_cleanup_active());
        loaded
            .update(json!({"ai_cleanup":{"enabled":false,"prompt":null}}))
            .unwrap();
        let restored = open();
        assert_eq!(restored.get().basic_cleanup_active(), previous);
        assert!(restored.get().ai_cleanup.prompt.is_none());
    }
}

#[test]
fn reasoning_picks_are_kept_per_custom_model_and_checked() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
    let saved = store
        .update(json!({"translate": {"reasoning": {"google/gemini-x": "high"}}}))
        .unwrap();
    assert_eq!(saved.translate.reasoning["google/gemini-x"], "high");
    // Back to the model's own setting: the deep patch cannot remove a key, so it stores "default".
    let back = store
        .update(json!({"translate": {"reasoning": {"google/gemini-x": "default"}}}))
        .unwrap();
    assert_eq!(back.translate.reasoning["google/gemini-x"], "default");
    let saved = store
        .update(json!({"translate": {"reasoning": {"google/gemini-x": "high"}}}))
        .unwrap();
    assert!(store.update(json!({"translate": {"reasoning": {"google/gemini-x": "turbo"}}})).is_err());
    assert!(store.update(json!({"translate": {"reasoning": {"not a model": "low"}}})).is_err());
    assert_eq!(store.get(), &saved);
}

#[test]
fn live_translation_is_off_by_default_and_its_delay_is_checked() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
    assert!(!store.get().translate.live);
    assert_eq!(store.get().translate.live_delay_ms, 800);
    assert!(store.get().translate.ipa, "IPA is on by default, as on the site");
    let saved = store
        .update(json!({"translate": {"live": true, "live_delay_ms": 1500}}))
        .unwrap();
    assert!(saved.translate.live);
    assert_eq!(saved.translate.live_delay_ms, 1500);
    for bad in [100, 4100, 850] {
        assert!(store.update(json!({"translate": {"live_delay_ms": bad}})).is_err(), "{bad}");
    }
    assert_eq!(store.get(), &saved);
}
