
use super::*;
// Synthetic waveforms supplied by bench/caption_noise.py. Return sample
// ranges and gate decisions only. Never print recognition results.
#[test]
#[ignore = "requires synthetic f32 fixtures on stdin"]
fn caption_noise_probe() {
    use std::io::Read;
    let mut input = std::io::stdin().lock();
    let mut header = [0u8; 4];
    while input.read_exact(&mut header).is_ok() {
        let count = u32::from_le_bytes(header) as usize;
        assert!(count <= 30 * 16000);
        let mut raw = vec![0; count * 4];
        input.read_exact(&mut raw).unwrap();
        let samples: Vec<_> = raw
            .chunks_exact(4)
            .map(|w| f32::from_le_bytes(w.try_into().unwrap()))
            .collect();
        for playback in [true, false] {
            for id in ["gigaam-ml-2", "large-v3-turbo"] {
                let mut settings = Settings {
                    engine: Engine::Local,
                    local_model: id.into(),
                    caption_session: true,
                    device: crate::settings::Device::Gpu,
                    ..Default::default()
                };
                settings.ai_cleanup.enabled = false;
                let cancel = AtomicBool::new(false);
                let mut split = Phrases::new(&settings);
                let mut ranges = vec![];
                for (i, frame) in samples.chunks(earshot::FRAME_SIZE).enumerate() {
                    split.push(frame);
                    while let Some(phrase) = split.next_frame(&cancel, playback).unwrap() {
                        let end = ((i + 1) * earshot::FRAME_SIZE).min(count);
                        let pos = samples[..end]
                            .windows(phrase.len())
                            .rposition(|w| w == phrase)
                            .unwrap();
                        let t = std::time::Instant::now();
                        let keep = caption_voice(&phrase);
                        let us = t.elapsed().as_micros();
                        let mut scaled = phrase;
                        if playback {
                            playback_gain(&mut scaled);
                        } else {
                            audio::gain(&mut scaled, &settings.gain);
                        }
                        let gain = scaled
                            .iter()
                            .zip(&samples[pos..])
                            .find(|(_, s)| s.abs() > 1e-7)
                            .map(|(a, b)| a / b)
                            .unwrap_or(1.0);
                        ranges.push((pos, scaled.len(), end, keep, us, gain));
                    }
                }
                println!("ranges={}", serde_json::to_string(&ranges).unwrap());
            }
        }
    }
}

#[test]
#[ignore = "bench/caption_noise.py supplies worker text on stdin"]
fn caption_score_probe() {
    let session = Session::new(&Settings::default(), Arc::new(AtomicBool::new(false)));
    for line in std::io::stdin().lines() {
        let text: String = serde_json::from_str(&line.unwrap()).unwrap();
        let mut shown = false;
        session
            .publish(text, &mut |_| {
                shown = true;
                Ok(())
            })
            .unwrap();
        println!("shown={}", shown as u8);
    }
}

// Whole recordings through a real session: phrases, voice checks, worker and the shown-or-not rule.
#[test]
#[ignore = "requires an installed model, AERRA_TEST_BINARY and length-prefixed f32 clips on stdin"]
fn caption_session_probe() {
    use std::{env, io::Read, path::PathBuf};
    let setup = crate::engines::WorkerSetup::new(
        PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice"),
        PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()),
    );
    let settings = Settings {
        engine: Engine::Local,
        local_model: env::var("AERRA_CAPTION_MODEL").unwrap_or_else(|_| "gigaam-ml-2".into()),
        device: if env::var_os("AERRA_CAPTION_GPU").is_some() { crate::settings::Device::Gpu } else { crate::settings::Device::Cpu },
        ..Default::default()
    };
    let bank = setup.open();
    let mut input = std::io::stdin().lock();
    let mut header = [0u8; 4];
    while input.read_exact(&mut header).is_ok() {
        let mut raw = vec![0; u32::from_le_bytes(header) as usize * 4];
        input.read_exact(&mut raw).unwrap();
        let samples: Vec<_> = raw.chunks_exact(4).map(|w| f32::from_le_bytes(w.try_into().unwrap())).collect();
        let mut session = Session::new(&settings, Arc::new(AtomicBool::new(false)));
        session.playback = true;
        let mut shown = vec![];
        for part in samples.chunks(800) {
            session.feed(part, &bank, &mut |text, _, _, times| { shown.push((times, text)); Ok(()) }).unwrap();
        }
        println!("clip={}", serde_json::to_string(&shown).unwrap());
    }
}
