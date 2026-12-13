#![cfg(all(windows, feature = "desktop"))]

use aerra_voice::{
    audio::{gain, has_speech},
    engines::{EngineBank, GpuBackend, PARAKEET_ID, PARAKEET_REDUX_ID, PARAKEET_ULTRA_ID},
    models::ModelStore,
    settings::{Engine, OutputMode, Settings},
};
use std::{env, fs, path::PathBuf, time::Instant};

fn read_pcm(variable: &str) -> Vec<f32> {
    let fixture = fs::read(env::var_os(variable).expect("PCM fixture path")).expect("PCM fixture");
    assert!(!fixture.is_empty() && fixture.len() % 4 == 0);
    fixture
        .chunks_exact(4)
        .map(|sample| f32::from_le_bytes(sample.try_into().expect("four sample bytes")))
        .collect()
}

#[test]
#[ignore = "uses the configured OpenRouter key and performs two paid short transcription requests"]
fn openrouter_accepts_two_short_typing_chunks() {
    let root = PathBuf::from(env::var_os("AERRA_SMOKE_ROOT").expect("AERRA_SMOKE_ROOT"));
    let mut audio = read_pcm("AERRA_SHORT_SPEECH_PCM");
    let end = audio
        .iter()
        .rposition(|sample| sample.abs() > 0.015)
        .expect("speech");
    audio.truncate((end + 3200).min(audio.len()));
    let model = env::var("AERRA_CLOUD_TEST_MODEL").expect("AERRA_CLOUD_TEST_MODEL");
    let expect = env::var("AERRA_SHORT_SPEECH_EXPECT").expect("expected text");
    let settings = Settings {
        engine: Engine::Openrouter,
        output_mode: OutputMode::Type,
        cloud_model: model,
        language: "en".into(),
        ..Settings::default()
    };
    let engines = EngineBank::new(root);
    for index in 1..=2 {
        let started = Instant::now();
        let result = engines
            .finalize(&audio, &settings)
            .unwrap_or_else(|error| panic!("cloud chunk {index}: {error}"));
        assert!(
            result.text.to_lowercase().contains(&expect.to_lowercase()),
            "unexpected recognition for chunk {index}"
        );
        eprintln!("Cloud chunk {index}: {:?}", started.elapsed());
    }
}

#[test]
#[ignore = "requires installed Moondream Parakeet weights and a 16 kHz mono float32 fixture"]
fn moondream_models_recognize_speech_on_cpu() {
    let root = PathBuf::from(env::var_os("AERRA_SMOKE_ROOT").expect("AERRA_SMOKE_ROOT"));
    let audio = read_pcm("AERRA_SMOKE_PCM");
    let needle = env::var("AERRA_SMOKE_EXPECT")
        .expect("expected text")
        .to_lowercase();
    let models = ModelStore::new(root.join("models"));
    let mut engines = EngineBank::new(root);
    engines.isolate_gpu(PathBuf::from(env!("CARGO_BIN_EXE_aerra-voice")));
    for id in [PARAKEET_ULTRA_ID, PARAKEET_REDUX_ID] {
        let settings = Settings {
            local_model: id.into(),
            ..Settings::default()
        };
        assert!(models.is_installed(id), "invalid weights for {id}");
        assert_eq!(engines.gpu(&settings).backend, GpuBackend::Cpu);
        let started = Instant::now();
        let result = engines
            .finalize(&audio, &settings)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
        assert!(
            result.text.to_lowercase().contains(&needle),
            "unexpected transcript for {id}"
        );
        eprintln!("{id} on CPU: {:?}", started.elapsed());
    }
}

#[test]
#[ignore = "requires Whisper weights and a short 16 kHz mono float32 speech fixture"]
fn speech_gate_accepts_quiet_words_and_whisper_recognizes_them() {
    let root = PathBuf::from(env::var_os("AERRA_SMOKE_ROOT").expect("AERRA_SMOKE_ROOT"));
    let audio = read_pcm("AERRA_SHORT_SPEECH_PCM");
    let needle = env::var("AERRA_SHORT_SPEECH_EXPECT").expect("AERRA_SHORT_SPEECH_EXPECT");
    assert!(
        has_speech(&audio, || false),
        "short phrase must pass the speech gate"
    );
    let mut quiet: Vec<_> = audio.iter().map(|sample| sample * 0.08).collect();
    assert!(
        has_speech(&quiet, || false),
        "quiet phrase must pass before normalization"
    );

    let settings = Settings {
        language: "en".into(),
        ..Settings::default()
    };
    gain(&mut quiet, &settings.gain);
    let mut engines = EngineBank::new(root);
    engines.isolate_gpu(PathBuf::from(env!("CARGO_BIN_EXE_aerra-voice")));
    assert_eq!(engines.gpu(&settings).backend, GpuBackend::Vulkan);
    let transcript = engines
        .finalize(&quiet, &settings)
        .expect("quiet speech transcribes");
    assert!(transcript
        .text
        .to_lowercase()
        .contains(&needle.to_lowercase()));
}

#[test]
#[ignore = "requires installed Whisper and Parakeet weights plus a 16 kHz mono float32 fixture"]
fn gpu_whisper_and_cpu_parakeet_recognize_the_same_fixture() {
    let root = PathBuf::from(env::var_os("AERRA_SMOKE_ROOT").expect("AERRA_SMOKE_ROOT"));
    let audio = read_pcm("AERRA_SMOKE_PCM");
    let needle = env::var("AERRA_SMOKE_EXPECT")
        .expect("AERRA_SMOKE_EXPECT")
        .to_lowercase();
    let models = ModelStore::new(root.join("models"));
    let mut engines = EngineBank::new(root.clone());
    engines.isolate_gpu(PathBuf::from(env!("CARGO_BIN_EXE_aerra-voice")));
    let mut settings = Settings {
        language: "en".into(),
        ..Settings::default()
    };
    assert!(models.is_installed(&settings.local_model));
    let started = Instant::now();
    let whisper = engines
        .finalize(&audio, &settings)
        .expect("Whisper transcribes");
    assert!(!whisper.cpu_fallback);
    let gpu = engines.gpu(&settings);
    assert_eq!(gpu.backend, GpuBackend::Vulkan);
    if let Ok(name) = env::var("AERRA_SMOKE_GPU") {
        assert_eq!(gpu.name.as_deref(), Some(name.as_str()));
    }
    assert!(whisper.text.to_lowercase().contains(&needle));
    eprintln!("Vulkan Whisper: {:?}", started.elapsed());

    settings.local_model = PARAKEET_ID.to_owned();
    assert!(models.is_installed(&settings.local_model));
    let started = Instant::now();
    let parakeet = engines
        .finalize(&audio, &settings)
        .expect("Parakeet transcribes");
    assert_eq!(engines.gpu(&settings).backend, GpuBackend::Cpu);
    assert!(parakeet.text.to_lowercase().contains(&needle));
    eprintln!("CPU Parakeet: {:?}", started.elapsed());

    {
        let started = Instant::now();
        engines.isolate_gpu(root.join("absent-test-worker.exe"));
        settings.local_model = "large-v3-turbo".into();
        let transcript = engines.finalize(&audio, &settings).expect("CPU fallback");
        assert!(transcript.cpu_fallback);
        assert_eq!(engines.gpu(&settings).backend, GpuBackend::Cpu);
        assert!(transcript.text.to_lowercase().contains(&needle));
        eprintln!("Whisper CPU fallback: {:?}", started.elapsed());
    }
}
