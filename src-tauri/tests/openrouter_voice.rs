use aerra_voice::{settings::SettingsStore, translate};
use serde_json::json;
use std::{env, fs::OpenOptions, io::Write, sync::atomic::AtomicBool};

#[test]
#[ignore = "requires explicit approval for one translation and one speech request on the configured key"]
fn live_custom_translation_and_voice() {
    // Refuse to repeat a paid run accidentally. Only the fixed synthetic phrase leaves this test.
    let mut clip = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(env::var_os("AERRA_LIVE_TEST_CLIP").expect("new output file for the approved run"))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut store = SettingsStore::open(dir.path(), None, |_, _| unreachable!()).unwrap();
    let settings = store.update(json!({"translate":{
        "model":"openai/gpt-4.1-mini",
        "speech_model":"google/gemini-2.5-flash-tts",
        "speech_voice":"Zephyr",
        "speech_format":"wav"
    }})).unwrap();
    let t = &settings.translate;
    let result = translate::translate_from(
        "Доброе утро! Встреча завтра.", t, Some("Russian"), "English (US)", false,
        &AtomicBool::new(false),
    );
    let audio = translate::speak("Good morning! The meeting is tomorrow.", Some("English (US)"), None, t);
    if let Ok(bytes) = &audio {
        clip.write_all(bytes).unwrap();
    }
    let translated = result.expect("translation");
    let text = translated.text.to_lowercase();
    assert!(text.contains("morning") && text.contains("tomorrow"));
    assert_eq!(translated.model, t.model);
    let bytes = audio.expect("speech");
    assert!(bytes.len() > 1000 && bytes.starts_with(b"RIFF"), "expected WAV, not fallback MP3");
}
