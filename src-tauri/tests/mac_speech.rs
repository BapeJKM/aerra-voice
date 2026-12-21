#![cfg(target_os = "macos")]
use aerra_voice::{
    engines::EngineBank,
    settings::{Device, Settings},
};
#[test]
#[ignore = "requires a generated speech fixture and verified Whisper weights"]
fn apple_speech_fixture() {
    let dir = std::path::PathBuf::from(
        std::env::var_os("AERRA_SMOKE_ROOT").expect("macOS smoke fixture"),
    );
    let wav = std::fs::read(dir.join("speech.wav")).unwrap();
    let mut i = 12;
    while &wav[i..i + 4] != b"data" {
        let n = u32::from_le_bytes(wav[i + 4..i + 8].try_into().unwrap()) as usize;
        i += 8 + n + (n % 2);
    }
    let size = u32::from_le_bytes(wav[i + 4..i + 8].try_into().unwrap()) as usize;
    let audio: Vec<f32> = wav[i + 8..i + 8 + size]
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    use aerra_voice::models::{ModelEvent, ModelStore};
    let store = ModelStore::new(dir.join("models"));
    let (tx, rx) = std::sync::mpsc::channel();
    store
        .download(
            "ribbon-1",
            std::sync::Arc::new(move |event| {
                let result = match event {
                    ModelEvent::Progress { .. } => return,
                    ModelEvent::Done { .. } => Ok(()),
                    ModelEvent::Failed { error_key, .. } => Err(error_key),
                };
                let _ = tx.send(result);
            }),
        )
        .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(240))
        .unwrap()
        .unwrap();
    let engines = EngineBank::new(dir);
    // A private field rules out struct update syntax outside the crate.
    let mut s = Settings::default();
    s.language = "en".into();
    s.device = Device::Cpu;
    for model in ["tiny", "ribbon-1"] {
        s.local_model = model.into();
        let result = engines.finalize(&audio, &s).unwrap();
        assert!(result.text.to_lowercase().contains("friday"));
    }
}
