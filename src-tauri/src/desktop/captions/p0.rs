use super::*;

#[cfg(windows)]
#[test]
#[ignore = "requires the local P0 synthetic clips and installed GigaAM"]
fn p0_caption_stream() {
    use sha2::{Digest, Sha256};
    use std::{env, fs, path::PathBuf, time::Instant};
    let hash = |data: &[u8]| {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let root = PathBuf::from(env::var_os("AERRA_P0_AUDIO").unwrap());
    let manifest = fs::read(root.join("manifest.json")).unwrap();
    // Only report output for these generated test signals.
    assert_eq!(
        hash(&manifest),
        "c544f708d1329a1da9a53b74df6be3eb494fe002e6177eb004109821e2dcbe12"
    );
    let clips: Vec<serde_json::Value> = serde_json::from_slice(&manifest).unwrap();
    let setup = crate::engines::WorkerSetup::new(
        PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice"),
        PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()),
    );
    let bank = setup.open();
    let settings = Settings {
        local_model: crate::engines::GIGAAM_ID.into(),
        engine: Engine::Local,
        device: crate::settings::Device::Cpu,
        ..Default::default()
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let cold = Instant::now();
    let warm = Session::new(&settings, cancel.clone());
    bank.caption_engine(&cancel)
        .unwrap()
        .finalize(&[0.0; 4000], &warm.settings, cancel.clone())
        .unwrap();
    println!("warmup_ms={}", cold.elapsed().as_millis());
    for case in clips.iter().chain(clips.iter().skip(1).take(1)) {
        let name = case["name"].as_str().unwrap();
        let bytes = fs::read(root.join(format!("{name}.f32"))).unwrap();
        assert_eq!(hash(&bytes), case["pcm_sha256"].as_str().unwrap());
        let mut audio: Vec<_> = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let end_ms = audio.iter().rposition(|v| v.abs() > 0.001).map(|i| i / 16);
        audio.extend([0.0; 16000]);
        let mut session = Session::new(&settings, cancel.clone());
        session.playback = true;
        let mut cues = Vec::new();
        let start = Instant::now();
        for (index, chunk) in audio.chunks(320).enumerate() {
            let deadline = Duration::from_millis(20 * (index as u64 + 1));
            thread::sleep(deadline.saturating_sub(start.elapsed()));
            session
                .feed(chunk, &bank, &mut |text, group, _, times| {
                    assert!(times[0] < times[1] && times[1] <= deadline.as_millis() as u64);
                    cues.push((start.elapsed().as_millis(), group, text));
                    Ok(())
                })
                .unwrap();
        }
        println!(
            "{}",
            serde_json::json!({"case":name,"end_ms":end_ms,"cues":cues})
        );
        if name == "en" {
            assert!(!cues.is_empty(), "missing speech");
        }
        if name == "silence" {
            assert!(cues.is_empty());
        }
    }
}
