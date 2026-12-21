// Compare recognition and translation on a non-sensitive 16 kHz mono float32 fixture.
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    let mut config = WhisperContextParameters::default();
    config.use_gpu(false);
    let ctx = WhisperContext::new_with_params(&args[1], config)?;
    let mut state = ctx.create_state()?;
    let pcm: Vec<_> = std::fs::read(&args[2])?
        .chunks_exact(4)
        .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
        .collect();
    for translate in [false, true] {
        let mut p = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: 5,
            patience: 1.0,
        });
        p.set_language(Some(&args[3]));
        p.set_translate(translate);
        p.set_n_threads(6);
        p.set_no_context(true);
        p.set_no_timestamps(true);
        p.set_print_progress(false);
        let start = std::time::Instant::now();
        state.full(p, &pcm)?;
        let text = state
            .as_iter()
            .map(|s| s.to_str_lossy().unwrap().into_owned())
            .collect::<String>();
        println!(
            "translate={translate} elapsed={:?} ascii_only={} characters={}",
            start.elapsed(),
            text.is_ascii(),
            text.chars().count()
        );
    }
    Ok(())
}
