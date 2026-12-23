//! How much the sound resembles speech, and whether a caption may be shown.
//!
//! The network is Silero VAD v6 (16 kHz branch), evaluated here so that every caption engine on
//! every platform gets the same signal without another runtime or file. whisper.cpp ships a port,
//! but it resets the state on each call and drops the 64 samples of context between frames.
use std::collections::VecDeque;

const FRAME: usize = 512;
const CONTEXT: usize = 64;
const HIDDEN: usize = 128;
const BINS: usize = 129;
/// (inputs, outputs, stride) of the encoder layers. Every kernel is 3 wide with padding 1.
const LAYERS: [(usize, usize, usize); 4] = [(BINS, 128, 1), (128, 64, 2), (64, 64, 2), (64, HIDDEN, 1)];

fn half(bits: u16) -> f32 {
    let sign = if bits >> 15 == 1 { -1.0 } else { 1.0 };
    let (exponent, fraction) = ((bits >> 10) & 31, (bits & 1023) as f32);
    sign * if exponent == 0 { fraction * 2f32.powi(-24) } else { (1.0 + fraction / 1024.0) * 2f32.powi(exponent as i32 - 15) }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    // Eight independent sums let the compiler vectorize without reordering floats.
    let mut sums = [0.0f32; 8];
    let (a8, a1) = a.as_chunks::<8>();
    let (b8, b1) = b.as_chunks::<8>();
    for (x, y) in a8.iter().zip(b8) {
        for i in 0..8 { sums[i] += x[i] * y[i]; }
    }
    sums.iter().sum::<f32>() + a1.iter().zip(b1).map(|(x, y)| x * y).sum::<f32>()
}

fn sigmoid(x: f32) -> f32 { 1.0 / (1.0 + (-x).exp()) }

struct Weights {
    basis: Vec<f32>,
    layers: Vec<(Vec<f32>, Vec<f32>)>,
    input: Vec<f32>,
    recurrent: Vec<f32>,
    gates: Vec<f32>,
    output: Vec<f32>,
    bias: f32,
}

impl Weights {
    fn load() -> Self {
        let bytes = include_bytes!("../../../data/silero-vad.bin");
        let mut values = bytes.as_chunks::<2>().0.iter().map(|&b| half(u16::from_le_bytes(b)));
        let mut take = |n: usize| values.by_ref().take(n).collect::<Vec<f32>>();
        let basis = take(2 * BINS * 256);
        let layers = LAYERS.iter().map(|&(i, o, _)| (take(o * i * 3), take(o))).collect();
        let (input, recurrent) = (take(4 * HIDDEN * HIDDEN), take(4 * HIDDEN * HIDDEN));
        let (gates, output) = (take(4 * HIDDEN), take(HIDDEN));
        let bias = take(1)[0];
        Self { basis, layers, input, recurrent, gates, output, bias }
    }
}

/// Follows one caption session. Feed every sample in order.
pub(super) struct Speech {
    weights: Weights,
    hidden: [f32; HIDDEN],
    cell: [f32; HIDDEN],
    context: [f32; CONTEXT],
    pending: Vec<f32>,
    peak: f32,
    /// First sample of the oldest kept frame.
    start: u64,
    scores: VecDeque<f32>,
}

impl Speech {
    pub(super) fn new() -> Self {
        Self {
            weights: Weights::load(),
            hidden: [0.0; HIDDEN],
            cell: [0.0; HIDDEN],
            context: [0.0; CONTEXT],
            pending: Vec::new(),
            peak: 0.0,
            start: 0,
            scores: VecDeque::new(),
        }
    }

    pub(super) fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
        let ready = self.pending.len() / FRAME * FRAME;
        let audio: Vec<f32> = self.pending.drain(..ready).collect();
        for frame in audio.as_chunks::<FRAME>().0 {
            let score = self.score(frame);
            self.scores.push_back(score);
        }
    }

    /// Drop scores of sound that no later phrase can contain. A fixed length would lose scores of
    /// phrases still waiting when recognition falls behind.
    pub(super) fn forget_before(&mut self, sample: u64) {
        while self.start + FRAME as u64 <= sample && self.scores.pop_front().is_some() {
            self.start += FRAME as u64;
        }
    }

    /// Highest probability of speech between two samples of the session.
    pub(super) fn between(&self, from: u64, to: u64) -> f32 {
        let frame = |sample: u64| (sample.saturating_sub(self.start) / FRAME as u64) as usize;
        let last = to.saturating_sub(self.start).div_ceil(FRAME as u64) as usize;
        self.scores.iter().take(last).skip(frame(from)).copied().fold(0.0, f32::max)
    }

    fn score(&mut self, frame: &[f32; FRAME]) -> f32 {
        // A quiet player must not look like silence. The recent peak decays by 35 dB in a second, so a
        // loud sound does not hide the voice after it.
        self.peak = frame.iter().fold(self.peak * 0.88, |p, x| p.max(x.abs()));
        let gain = if (1e-5..0.1).contains(&self.peak) { 0.1 / self.peak } else { 1.0 };
        let mut audio = [0.0f32; CONTEXT + FRAME + 64];
        audio[..CONTEXT].copy_from_slice(&self.context);
        audio[CONTEXT..CONTEXT + FRAME].copy_from_slice(frame);
        self.context.copy_from_slice(&frame[FRAME - CONTEXT..]);
        for i in 0..64 { audio[CONTEXT + FRAME + i] = audio[CONTEXT + FRAME - 2 - i]; }
        for value in &mut audio { *value *= gain; }

        // Columns of time, each a row of channels.
        let w = &self.weights;
        let mut columns: Vec<Vec<f32>> = (0..4).map(|t| {
            let window = &audio[t * 128..t * 128 + 256];
            let part = |k: usize| dot(&w.basis[k * 256..(k + 1) * 256], window);
            (0..BINS).map(|k| part(k).hypot(part(k + BINS))).collect()
        }).collect();
        for (&(inputs, outputs, stride), (weight, bias)) in LAYERS.iter().zip(&w.layers) {
            // One padded buffer per channel keeps the three kernel taps adjacent.
            let steps = columns.len();
            let mut taps = vec![0.0f32; inputs * 3];
            columns = (0..steps).step_by(stride).map(|t| {
                for channel in 0..inputs {
                    for tap in 0..3 {
                        taps[channel * 3 + tap] = (t + tap).checked_sub(1)
                            .and_then(|at| columns.get(at)).map_or(0.0, |column| column[channel]);
                    }
                }
                (0..outputs).map(|o| {
                    (dot(&weight[o * inputs * 3..(o + 1) * inputs * 3], &taps) + bias[o]).max(0.0)
                }).collect()
            }).collect();
        }
        // ONNX gate order: input, output, forget, cell.
        let gate = |i: usize| {
            let row = i * HIDDEN..(i + 1) * HIDDEN;
            dot(&w.input[row.clone()], &columns[0]) + dot(&w.recurrent[row], &self.hidden) + w.gates[i]
        };
        let gates: Vec<f32> = (0..4 * HIDDEN).map(gate).collect();
        for i in 0..HIDDEN {
            self.cell[i] = sigmoid(gates[i + 2 * HIDDEN]) * self.cell[i]
                + sigmoid(gates[i]) * gates[i + 3 * HIDDEN].tanh();
            self.hidden[i] = sigmoid(gates[i + HIDDEN]) * self.cell[i].tanh();
        }
        let positive = self.hidden.map(|x| x.max(0.0));
        sigmoid(dot(&w.output, &positive) + w.bias)
    }
}

/// Recognizer confidence that outweighs a doubt about the sound or the language.
const SURE: f32 = 0.75;

/// Recognizers answer noise with confident-looking words ("Thank you.", "Bu oldu."). A caption that
/// was not clearly heard is not shown: the less the sound resembles speech, the surer the
/// recognizer has to be. Models that report a trustworthy score get a higher limit. Measured in docs/caption-noise.md.
pub(super) fn heard(speech: f32, confidence: Option<f32>, model: &str) -> bool {
    // Cloud models and Nemotron report no confidence, so the sound alone decides.
    let Some(confidence) = confidence else { return speech >= 0.2 };
    // Whisper is unsure of right words too: a higher limit there costs up to 15% of them in noise.
    let whisper = matches!(model, "base" | "small" | "medium" | "large-v3-turbo");
    confidence >= if speech < 0.2 { SURE } else if whisper { 0.28 } else if speech >= 0.9 { 0.4 } else { 0.6 }
}

/// Letters that are too many for a slip of the recognizer.
pub(super) const LONG: usize = 12;

/// Whether a phrase in another language than its session is shown. It is usually an unclear
/// phrase of the session's own language, so the recognizer has to be as sure as for sound that does
/// not resemble speech. Nemotron reports no confidence, so there the phrase has to be long.
pub(super) fn may_leave(text: &str, confidence: Option<f32>) -> bool {
    confidence.map_or(super::language::letters(text) >= LONG, |confidence| confidence >= SURE)
}

/// Text that names a sound instead of saying something: "*music*", "[Applause]", a lone "Mm-hmm."
pub(super) fn only_sounds(text: &str) -> bool {
    let mut words = String::new();
    let mut closing = None;
    for c in text.chars() {
        match (closing, c) {
            (Some(end), _) if c == end => closing = None,
            (Some(_), _) => {}
            (None, '*' | '♪') => closing = Some(c),
            (None, '[') => closing = Some(']'),
            (None, '(') => closing = Some(')'),
            (None, _) => words.push(c),
        }
    }
    // An unclosed mark is ordinary text, such as a footnote star.
    if closing.is_some() { return false; }
    words.to_lowercase().split(|c: char| !c.is_alphanumeric())
        .all(|word| matches!(word, "" | "mm" | "mmm" | "hm" | "hmm" | "mhm" | "м" | "мм" | "ммм" | "хм"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclear_captions_need_a_surer_recognizer() {
        let heard = |speech, confidence| super::heard(speech, confidence, "parakeet-ultra");
        assert!(heard(0.95, Some(0.5)));
        assert!(!heard(0.95, Some(0.3)));
        assert!(!heard(0.5, Some(0.55)));
        assert!(heard(0.5, Some(0.65)));
        assert!(!heard(0.05, Some(0.7)));
        assert!(heard(0.05, Some(0.8)));
        assert!(heard(0.9, None));
        assert!(!heard(0.05, None));
        assert!(super::heard(0.5, Some(0.3), "small") && !super::heard(0.5, Some(0.2), "small"));
    }

    #[test]
    fn another_language_needs_a_sure_recognizer_or_a_long_phrase() {
        assert!(!may_leave("Что ты слышишь?", Some(0.53)));
        assert!(may_leave("Что ты слышишь?", Some(0.93)));
        // Nemotron wrote the first one for English under music.
        assert!(!may_leave("بس كثير", None));
        assert!(may_leave("Мадагаскар намного больше", None));
    }

    #[test]
    fn sounds_without_words_are_not_captions() {
        for text in ["*music*", " *cough* *cough*", "[Applause]", "(laughs)", "♪♪", "Mm-hmm.", "Hmm.", "Хм..."] {
            assert!(only_sounds(text), "{text}");
        }
        for text in ["Thank you.", "Спасибо.", "[Kyle] Stop it!", "Да.", "5 * 3", "Mm-hmm, right."] {
            assert!(!only_sounds(text), "{text}");
        }
    }

    #[test]
    fn silence_and_noise_do_not_resemble_speech() {
        let mut speech = Speech::new();
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..32_000).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 65_536.0 * 0.1 - 0.05
        }).collect();
        speech.push(&vec![0.0; 16_000]);
        for part in noise.chunks(713) { speech.push(part); }
        assert!(speech.between(0, 48_000) < 0.2, "{}", speech.between(0, 48_000));
    }

    #[test]
    fn scores_wait_for_their_phrase_and_keep_the_timeline() {
        let mut speech = Speech::new();
        // Recognition fell 40 s behind: the oldest score must still be there.
        speech.scores = VecDeque::from(vec![0.0; 40 * 16_000 / FRAME]);
        speech.scores[3] = 0.7;
        let frame = FRAME as u64;
        assert_eq!(speech.between(3 * frame, 4 * frame), 0.7);
        speech.forget_before(3 * frame + 10);
        assert_eq!(speech.between(3 * frame, 4 * frame), 0.7);
        assert_eq!(speech.between(4 * frame, 9 * frame), 0.0);
        speech.forget_before(u64::MAX);
        assert!(speech.scores.is_empty());
    }

    #[test]
    #[ignore = "f32le speech on stdin, prints one score per frame for comparison with the original"]
    fn speech_scores_probe() {
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut raw).unwrap();
        let audio: Vec<f32> = raw.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect();
        let mut speech = Speech::new();
        let start = std::time::Instant::now();
        speech.push(&audio);
        println!("ms={}", start.elapsed().as_millis());
        println!("scores={:?}", speech.scores.make_contiguous());
    }
}
