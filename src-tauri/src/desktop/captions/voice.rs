// Earshot can also open on a short burst of air or static. Look for a
// periodic component in several overlapping 30 ms windows before decoding.
// Relative energy keeps the test independent of the playback gain.
pub(super) fn caption_voice(samples: &[f32]) -> bool {
    const WINDOW: usize = 480;
    let energy = |frame: &[f32]| frame.iter().map(|x| x * x).sum::<f32>();
    let frames = || samples.windows(WINDOW).step_by(160);
    // A transient up to 10 ms long can span four overlapping windows
    // when it straddles the hop boundary. Ignore those peaks.
    let mut peaks = [0.0_f32; 5];
    for frame in frames() {
        let power = energy(frame);
        if power > peaks[0] {
            peaks[0] = power;
            peaks.sort_unstable_by(f32::total_cmp);
        }
    }
    let peak = peaks[0];
    if peak <= 0.0 {
        return false;
    }
    let mut voiced = 0;
    for frame in frames() {
        let power = energy(frame);
        if power < peak * 0.0064 {
            continue;
        }
        // 76 to 400 Hz. Use the full window power so an isolated impulse
        // does not acquire high correlation at the end of the frame.
        let correlation = |lag: usize| frame[lag..].iter().zip(frame).map(|(x, y)| x * y).sum::<f32>();
        // A short vowel with moving pitch has weaker periodicity. Accept
        // weaker matches only when adjacent samples still vary smoothly,
        // unlike a broadband burst. No recognized words enter this check.
        let smooth = correlation(2) > 0.625 * power;
        if (40..211).step_by(2).any(|lag| {
            let dot = correlation(lag);
            // Lower pitches have fewer overlapping samples. Compensate
            // for that loss without accepting a weak match on a tiny tail.
            let fraction = (WINDOW - lag) as f32 / WINDOW as f32;
            dot > 0.5 * power || (smooth && dot > (0.6 * fraction).max(0.35) * power)
        }) {
            voiced += 1;
            if voiced >= 2 {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quiet_voicing_survives_an_isolated_loud_click() {
        let mut audio = vec![0.0; 8000];
        assert!(!caption_voice(&audio));
        audio[479] = 0.99;
        audio[480] = -0.99;
        assert!(!caption_voice(&audio));
        for (i, s) in audio[1200..].iter_mut().enumerate() {
            *s = 0.00005 * (i as f32 * 0.08).sin();
        }
        assert!(caption_voice(&audio));
    }
}
