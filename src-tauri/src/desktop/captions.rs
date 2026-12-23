//! Local or cloud, phrase-level captions. The caller owns the worker thread and the cancellation
//! token. Stop or pause by cancelling this session. Resume with a fresh token and input.
use super::live_typing::Phrases;
use crate::{
    app_audio::AppInput,
    audio::{self, CaptionInput},
    engines::{Engine as _, EngineBank},
    settings::{Engine, GainMode, Settings},
};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;

/// Exactly one source per session. A failure ends the session, never switches the source.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Microphone(String),
    App(String),
    #[cfg(windows)]
    Tab,
    /// Everything the computer plays, except Aerra Voice.
    System,
}

impl Source {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Microphone(_) => "microphone",
            Self::App(_) => "app",
            #[cfg(windows)]
            Self::Tab => "tab",
            Self::System => "system",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Microphone(id) | Self::App(id) => id,
            #[cfg(windows)]
            Self::Tab => "tab",
            Self::System => "system",
        }
    }
}

enum Input {
    Microphone(CaptionInput),
    App(AppInput),
    #[cfg(windows)]
    Tab(crate::tab_audio::TabInput),
}

impl Input {
    fn open(source: &Source, cancelled: &Arc<AtomicBool>, _failure: &Arc<std::sync::OnceLock<&'static str>>) -> Result<Self> {
        Ok(match source {
            Source::Microphone(id) => Self::Microphone(CaptionInput::open(id)?),
            Source::App(id) => Self::App(AppInput::open(id, cancelled.clone())?),
            #[cfg(windows)]
            Source::Tab => Self::Tab(crate::tab_audio::TabInput::open(cancelled.clone(), _failure.clone())?),
            Source::System => Self::App(AppInput::open_system(cancelled.clone())?),
        })
    }

    fn read(&self) -> Result<Vec<f32>> {
        match self {
            Self::Microphone(input) => input.read(),
            Self::App(input) => input.read(),
            #[cfg(windows)]
            Self::Tab(input) => input.read(),
        }
    }

    /// The program plays, but Windows gives silence because it is muted in the volume mixer.
    fn muted(&self) -> bool {
        matches!(self, Self::App(input) if input.muted())
    }

    fn check(&self) -> Result<()> {
        match self {
            Self::Microphone(input) => input.check(),
            Self::App(input) => input.check(),
            #[cfg(windows)]
            Self::Tab(input) => input.check(),
        }
    }
}

pub fn run(
    source: &Source,
    engines: &EngineBank,
    settings: &Settings,
    cancelled: Arc<AtomicBool>,
    closing: Arc<AtomicBool>,
    failure: Arc<std::sync::OnceLock<&'static str>>,
    clock: Arc<AtomicU64>,
    ready: impl FnOnce() -> Result<()>,
    mut activity: impl FnMut(u64),
    mut muted: impl FnMut(bool),
    mut emit: impl FnMut(String, u64, u64, [u64; 2]) -> Result<()>,
) -> Result<()> {
    let mut chosen = settings.clone();
    if chosen.engine == Engine::Local && engines.gpu(&chosen).backend == crate::engines::GpuBackend::Cpu {
        chosen.device = crate::settings::Device::Cpu;
    }
    let mut session = Session::new(&chosen, cancelled);
    session.clock = clock;
    session.closing = closing;
    // A program has no ambient noise floor, so even a very low player volume can be raised.
    session.playback = !matches!(source, Source::Microphone(_));
    // Arm the tab bridge before warming a cold model. Other sources still open afterwards.
    #[cfg(windows)]
    let shared = if matches!(source, Source::Tab) {
        Some(Input::open(source, &session.cancelled, &failure)?)
    } else { None };
    #[cfg(not(windows))]
    let shared: Option<Input> = None;
    if session.settings.engine == Engine::Local {
        engines.caption_engine(&session.cancelled)?.is_ready(&session.settings)?;
        session.check()?;
        // Never warm a cloud session with synthetic audio.
        if engines.timing_context(&session.settings).is_some_and(|(_, cold)| cold) {
            engines.caption_engine(&session.cancelled)?.finalize(
                &[0.0; 4000], &session.settings, session.closing.clone(),
            )?;
        }
    }
    session.check()?;
    let input = match shared {
        Some(input) => input,
        None => Input::open(source, &session.cancelled, &failure)?,
    };
    session.check()?;
    ready()?;
    let mut next_activity = Instant::now();
    let mut silence = Silence::new(next_activity);
    loop {
        session.check()?;
        let samples = input.read()?;
        if let Some(on) = silence.watch(&samples, Instant::now(), || input.muted()) {
            session.check()?;
            muted(on);
        }
        if samples.is_empty() {
            thread::sleep(Duration::from_millis(16));
            continue;
        }
        session.feed(&samples, engines, &mut |text, group, epoch, times| {
            input.check()?;
            emit(text, group, epoch, times)
        })?;
        // A continuous phrase can outlast the overlay's idle timer.
        if session.phrases.speech_in_progress() && Instant::now() >= next_activity {
            session.check()?;
            activity(session.phrases.speech_group());
            next_activity = Instant::now() + Duration::from_millis(400);
        }
    }
}

/// Digital silence comes from a program that says nothing or from one muted in the Windows mixer.
struct Silence {
    since: Instant,
    asked: Instant,
    muted: bool,
}

impl Silence {
    fn new(now: Instant) -> Self {
        Self { since: now, asked: now, muted: false }
    }

    /// Asks Windows once a second after two seconds of silence. Returns a changed answer only.
    fn watch(&mut self, samples: &[f32], now: Instant, ask: impl FnOnce() -> bool) -> Option<bool> {
        let muted = if samples.iter().any(|&x| x != 0.0) {
            self.since = now;
            false
        } else if now - self.since >= Duration::from_secs(2) && now - self.asked >= Duration::from_secs(1) {
            self.asked = now;
            ask()
        } else {
            return None;
        };
        (muted != std::mem::replace(&mut self.muted, muted)).then_some(muted)
    }
}

/// Playback has no ambient microphone floor. Match the level of complete phrases
/// even at very low player volume, protecting peaks and leaving digital silence alone.
fn playback_gain(samples: &mut [f32]) {
    let peak = samples.iter().map(|x| x.abs()).fold(0.0, f32::max);
    if peak < 1e-6 { return; }
    let rms = (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt();
    let gain = (0.05 / rms).min(0.99 / peak);
    for value in samples { *value *= gain; }
}

/// A volume change or a loud sound inside a phrase leaves the voice beside it far below the rest,
/// and the recognizer skips it. Raise every stretch that is much quieter than the loudest one.
/// Measured in docs/caption-noise.md.
fn level(samples: &mut [f32]) {
    const BLOCK: usize = audio::SAMPLE_RATE as usize / 50;
    /// 240 ms on each side: longer than the gaps between words, so those are not raised.
    const REACH: usize = 12;
    /// Speech varies by 10 dB on its own. Only what lies deeper is raised, up to that depth.
    const KEEP: f32 = 0.3;
    const MOST: f32 = 100.0;
    let loud: Vec<f32> = samples.chunks(BLOCK)
        .map(|b| (b.iter().map(|x| x * x).sum::<f32>() / b.len() as f32).sqrt()).collect();
    let near: Vec<f32> = (0..loud.len())
        .map(|i| loud[i.saturating_sub(REACH)..loud.len().min(i + REACH + 1)].iter().copied().fold(0.0, f32::max)).collect();
    let top = near.iter().copied().fold(0.0, f32::max);
    if top < 1e-6 { return; }
    let gain: Vec<f32> = near.iter().map(|&n| (top * KEEP / n.max(top * 1e-5)).clamp(1.0, MOST)).collect();
    if gain.iter().all(|&g| g == 1.0) { return; }
    for (i, block) in samples.chunks_mut(BLOCK).enumerate() {
        let (from, to) = (gain[i.saturating_sub(1)].min(gain[i]), gain[i]);
        let len = block.len() as f32;
        for (n, value) in block.iter_mut().enumerate() { *value *= from + (to - from) * n as f32 / len; }
    }
}

pub(super) mod language;
mod speech;
mod voice;
use voice::caption_voice;

struct Session {
    clock: Arc<AtomicU64>,
    playback: bool,
    settings: Settings,
    phrases: Phrases,
    speech: speech::Speech,
    language: language::Language,
    /// Samples fed to this session. The shared clock spans pauses, which open a new session.
    received: u64,
    cancelled: Arc<AtomicBool>,
    /// Breaks off local recognition. A pause only sets `cancelled` and drops the finished phrase.
    closing: Arc<AtomicBool>,
}

impl Session {
    fn new(source: &Settings, cancelled: Arc<AtomicBool>) -> Self {
        let mut settings = Settings {
            engine: source.engine,
            cloud_model: source.cloud_model.clone(),
            model_idle_minutes: source.model_idle_minutes,
            caption_session: true,
            local_model: source.local_model.clone(),
            language: source.language.clone(),
            device: source.device,
            // The manual boost is made for dictation. Captions find the level themselves.
            gain: crate::settings::Gain { mode: GainMode::Auto, ..source.gain },
            dictionary: Vec::new(),
            ..Default::default()
        };
        settings.ai_cleanup.enabled = false;
        Self {
            clock: Arc::default(),
            playback: false,
            phrases: Phrases::new(&settings),
            speech: speech::Speech::new(),
            language: language::Language::new(&settings.language),
            received: 0,
            settings,
            closing: cancelled.clone(),
            cancelled,
        }
    }

    fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        Ok(())
    }

    fn feed(
        &mut self,
        samples: &[f32],
        engines: &EngineBank,
        emit: &mut impl FnMut(String, u64, u64, [u64; 2]) -> Result<()>,
    ) -> Result<()> {
        self.check()?;
        let n = samples.len() as u64;
        let received = self.clock.fetch_add(n, Ordering::Relaxed) + n;
        self.received += n;
        self.speech.push(samples);
        self.phrases.push(samples);
        while let Some(mut phrase) = self.phrases.next_frame(&self.cancelled, self.playback)? {
            // The input can contain many phrases. Exclude unread samples, including
            // the retained suffix at a hard split. Discarded silence advances time.
            let end = received - self.phrases.buffered_samples() as u64;
            let ms = |sample: u64| sample * 1000 / audio::SAMPLE_RATE as u64;
            let times = [ms(end - phrase.len() as u64), ms(end)];
            if self.playback { level(&mut phrase); }
            if !caption_voice(&phrase) {
                self.phrases.context_epoch += 1;
                continue;
            }
            let end = self.received - self.phrases.buffered_samples() as u64;
            let likeness = self.speech.between(end - phrase.len() as u64, end);
            if self.playback {
                playback_gain(&mut phrase);
            } else {
                audio::gain(&mut phrase, &self.settings.gain);
            }
            let result = match self.settings.engine {
                Engine::Local => engines.caption_engine(&self.cancelled)?.finalize(
                    &phrase, &self.settings, self.closing.clone(),
                )?,
                Engine::Openrouter => engines.finalize_cancellable(
                    &phrase, &self.settings, self.cancelled.clone(),
                )?,
            };
            let group = self.phrases.speech_group();
            let epoch = self.phrases.context_epoch;
            let mut published = false;
            if speech::heard(likeness, result.confidence, &self.settings.local_model) && self.fits(&result.text, result.confidence) {
                self.publish(result.text, &mut |text| {
                    published = true;
                    emit(text, group, epoch, times)
                })?;
            }
            if !published {
                self.phrases.context_epoch += 1;
            }
        }
        self.speech.forget_before(self.received - self.phrases.buffered_samples() as u64);
        Ok(())
    }

    /// Whether the phrase belongs to the language of this session or is clear enough to leave it.
    fn fits(&mut self, text: &str, confidence: Option<f32>) -> bool {
        // Cloud models report no confidence and were not measured, so they stay as they are.
        if self.settings.engine != Engine::Local || speech::only_sounds(text) {
            return true;
        }
        let sure = speech::may_leave(text, confidence);
        let shown = !self.language.left_by(text) || sure;
        self.language.follow(text, shown, sure && language::letters(text) >= speech::LONG);
        shown
    }

    fn publish(&self, text: String, emit: &mut impl FnMut(String) -> Result<()>) -> Result<()> {
        self.check()?;
        // A short acoustic tail can decode to punctuation alone. A lone "uh" or "эм" is a
        // hesitation, not something the speaker said.
        if !speech::only_sounds(&text) && !crate::fillers::only_hesitation(&text) {
            emit(text)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Continue costs after a pause: with the model still loaded, and with a new process.
    #[test]
    #[cfg(windows)]
    #[ignore = "requires an installed model (AERRA_CAPTION_MODEL) and AERRA_TEST_BINARY"]
    fn continue_after_a_pause_needs_no_loading() {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice");
        let model = env::var("AERRA_CAPTION_MODEL").unwrap_or_else(|_| "gigaam-ml-2".into());
        let settings = Settings { local_model: model, caption_session: true, ..Default::default() };
        let open = || {
            let mut bank = EngineBank::new(dir.clone());
            bank.isolate_gpu(PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()));
            bank
        };
        let ask = |bank: &EngineBank, samples: usize, closing: Arc<AtomicBool>| {
            let started = Instant::now();
            let result = bank.caption_engine(&closing).unwrap().finalize(&vec![0.0; samples], &settings, closing.clone());
            (started.elapsed().as_millis(), result.is_ok())
        };
        for round in 1..=3 {
            let bank = open();
            let (cold, _) = ask(&bank, 4000, Arc::default());
            // A pause in the middle of a phrase lets it finish.
            let (phrase, _) = ask(&bank, 96_000, Arc::default());
            let (kept, ok) = ask(&bank, 4000, Arc::default());
            assert!(ok);
            // A stop breaks it off and closes the process.
            let closing = Arc::new(AtomicBool::new(false));
            let late = closing.clone();
            let stop = thread::spawn(move || { thread::sleep(Duration::from_millis(5)); late.store(true, Ordering::Release); });
            let (stopped, finished) = ask(&bank, 960_000, closing);
            stop.join().unwrap();
            let (again, _) = ask(&bank, 4000, Arc::default());
            println!("round {round}: load {cold} ms, 6 s phrase {phrase} ms, continue {kept} ms, stop {stopped} ms (finished {finished}), after stop {again} ms");
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires installed GigaAM and synthetic speech"]
    fn captions_continue_while_dictation_holds_the_model() {
        use std::{env, path::PathBuf};
        let setup = crate::engines::WorkerSetup::new(
            PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice"),
            PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()),
        );
        let dictation = setup.open();
        let token = Arc::new(AtomicBool::new(false));
        let settings = Settings {
            local_model: crate::engines::GIGAAM_ID.into(),
            engine: Engine::Local,
            device: crate::settings::Device::Cpu,
            ..Default::default()
        };
        let bytes = std::fs::read(env::var_os("AERRA_SHORT_SPEECH_PCM").unwrap()).unwrap();
        let mut audio: Vec<_> = bytes.chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        let mut held = dictation.caption_engine(&token).unwrap();
        assert!(!held.finalize(&audio, &settings, token.clone()).unwrap().text.is_empty());
        audio.extend([0.0; 16000]);
        for _ in 0..2 {
            let bank = setup.open();
            let cancel = Arc::new(AtomicBool::new(false));
            let mut session = Session::new(&settings, cancel.clone());
            let mut count = 0;
            session.feed(&audio, &bank, &mut |_, _, _, _| { count += 1; Ok(()) }).unwrap();
            assert_eq!(count, 1);
            cancel.store(true, Ordering::Release);
            assert!(!token.load(Ordering::Acquire));
        }
        drop(held);
        assert_eq!(dictation.timing_context(&settings).unwrap().1, false);
    }

    #[test]
    fn playback_gain_preserves_shape_and_silence_at_different_volumes() {
        let mut silent = [0.0; 256];
        playback_gain(&mut silent);
        assert_eq!(silent, [0.0; 256]);
        for level in [1.0, 0.1, 0.01, 0.001] {
            let mut phrase = [0.25 * level, -0.25 * level];
            playback_gain(&mut phrase);
            assert!((phrase[0] - 0.05).abs() < 1e-6);
            assert!((phrase[1] + 0.05).abs() < 1e-6);
        }
    }

    #[test]
    fn a_volume_change_inside_a_phrase_is_evened_out_and_plain_speech_is_not_touched() {
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let voice = |volume: f32| (0..16_000).map(move |i| 0.1 * volume * (i as f32 * 0.08).sin());
        for (first, second) in [(1.0, 0.03), (0.03, 1.0), (1.0, 0.001)] {
            let mut phrase: Vec<f32> = voice(first).chain(voice(second)).collect();
            level(&mut phrase);
            // The stretch next to the change belongs to the loud side.
            let (a, b) = (rms(&phrase[..11_000]), rms(&phrase[21_000..]));
            let apart = 20.0 * (a.max(b) / a.min(b)).log10();
            assert!(apart < if first.min(second) > 0.01 { 11.0 } else { 21.0 }, "{first} {second}: {apart} dB");
        }
        // A pause between words, a softer word and silence stay as they are.
        let mut plain: Vec<f32> = voice(1.0).chain([0.0001; 5000]).chain(voice(0.4)).collect();
        let before = plain.clone();
        level(&mut plain);
        assert_eq!(plain, before);
        let mut silent = [0.0; 4000];
        level(&mut silent);
        assert_eq!(silent, [0.0; 4000]);
    }

    #[test]
    fn a_muted_program_is_reported_once_and_forgotten_when_sound_returns() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut silence = Silence::new(start);
        assert_eq!(silence.watch(&[0.0; 8], at(1900), || panic!("asked too early")), None);
        // Nothing is playing: captions wait, there is nothing to say.
        assert_eq!(silence.watch(&[], at(2100), || false), None);
        assert_eq!(silence.watch(&[0.0; 8], at(2500), || panic!("asked too often")), None);
        assert_eq!(silence.watch(&[0.0; 8], at(3200), || true), Some(true));
        assert_eq!(silence.watch(&[0.0; 8], at(4300), || true), None);
        assert_eq!(silence.watch(&[0.0, 1e-6], at(4400), || panic!("sound is not silence")), Some(false));
        assert_eq!(silence.watch(&[0.0; 8], at(5000), || panic!("asked too early")), None);
        // Unmuted while nothing is said.
        assert_eq!(silence.watch(&[0.0; 8], at(7000), || true), Some(true));
        assert_eq!(silence.watch(&[0.0; 8], at(8100), || false), Some(false));
    }

    #[test]
    fn captions_find_the_level_themselves_and_leave_the_dictation_boost_alone() {
        let source = Settings { gain: crate::settings::Gain { mode: GainMode::Manual, manual_db: 10.0 }, ..Default::default() };
        let session = Session::new(&source, Arc::default());
        assert_eq!(session.settings.gain.mode, GainMode::Auto);
        assert_eq!(source.gain.mode, GainMode::Manual);
    }

    #[test]
    fn session_uses_explicit_engine_without_dictation_cleanup() {
        let mut source = Settings {
            engine: Engine::Openrouter,
            language: "ru".into(),
            ..Default::default()
        };
        source.ai_cleanup.enabled = true;
        let cancel = Arc::new(AtomicBool::new(false));
        let session = Session::new(&source, cancel.clone());
        assert_eq!(session.settings.engine, Engine::Openrouter);
        assert!(session.settings.dictionary.is_empty());
        assert!(!session.settings.ai_cleanup.enabled);
        assert_eq!(session.settings.language, "ru");
        assert_eq!(source.engine, Engine::Openrouter);
        cancel.store(true, Ordering::Release);
        assert_eq!(session.check(), Err("cancelled"));
    }

    #[test]
    fn an_unsure_phrase_in_another_language_is_not_a_caption() {
        let show = |engine, language: &str, last: (&str, Option<f32>)| {
            let settings = Settings { engine, language: language.into(), ..Default::default() };
            let mut session = Session::new(&settings, Arc::default());
            for text in ["We gotta go in the water, bro.", "You can use it.", "*music*"] {
                assert!(session.fits(text, Some(0.9)), "{text}");
            }
            session.fits(last.0, last.1)
        };
        // Parakeet Ultra wrote this for an English line of a stream.
        assert!(!show(Engine::Local, "auto", ("Что ты слышишь?", Some(0.53))));
        // One real phrase in another language stays possible.
        assert!(show(Engine::Local, "auto", ("Что ты слышишь?", Some(0.93))));
        assert!(show(Engine::Local, "auto", ("Do J.", Some(0.3))));
        // The chosen language decides, whatever was recognized so far.
        assert!(!show(Engine::Local, "ru", ("You can use it.", Some(0.5))));
        assert!(show(Engine::Local, "ru", ("Что ты слышишь?", Some(0.53))));
        assert!(show(Engine::Openrouter, "auto", ("Что ты слышишь?", None)));
    }

    #[test]
    fn caption_publication_discards_empty_and_late_results_and_propagates_errors() {
        let cancel = Arc::new(AtomicBool::new(false));
        let session = Session::new(&Settings::default(), cancel.clone());
        session
            .publish(" ... ".into(), &mut |_| panic!("empty cue"))
            .unwrap();
        session
            .publish("Ummm...".into(), &mut |_| panic!("hesitation cue"))
            .unwrap();
        let mut shown = Vec::new();
        session
            .publish("Uh, let's go.".into(), &mut |t| {
                shown.push(t);
                Ok(())
            })
            .unwrap();
        assert_eq!(shown, ["Uh, let's go."]);
        assert_eq!(
            session.publish("12".into(), &mut |_| Err("closed")),
            Err("closed")
        );
        cancel.store(true, Ordering::Release);
        assert_eq!(
            session.publish("late".into(), &mut |_| panic!("late cue")),
            Err("cancelled")
        );
    }

    #[test]
    fn caption_silence_never_submits_audio() {
        let mut phrases = Phrases::new(&Settings::default());
        let cancel = AtomicBool::new(false);
        for _ in 0..200 {
            phrases.push(&[0.0; 713]);
            assert!(phrases.next(&cancel).unwrap().is_none());
            assert!(!phrases.speech_in_progress());
        }
        cancel.store(true, Ordering::Release);
        phrases.push(&[0.0; 512]);
        assert_eq!(phrases.next(&cancel), Err("cancelled"));
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "records the default microphone with the user's consent, needs Ribbon 1"]
    fn live_microphone_captions_with_a_person_speaking() {
        use crate::settings::Device;
        use std::{env, path::PathBuf, time::Instant};
        let mic = audio::microphones().unwrap().into_iter().find(|m| m.is_default).unwrap();
        let mut engines =
            EngineBank::new(PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice"));
        engines.isolate_gpu(PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()));
        let settings = Settings {
            local_model: "ribbon-1".into(),
            device: Device::Cpu,
            ..Default::default()
        };
        let seconds: u64 = env::var("AERRA_LIVE_SECONDS").map_or(30, |s| s.parse().unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let stopper = {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(seconds));
                cancel.store(true, Ordering::Release);
            })
        };
        let opened = std::cell::Cell::new(None);
        let mut cues = 0;
        let result = run(
            &Source::Microphone(mic.id),
            &engines,
            &settings,
            cancel.clone(),
            cancel,
            Arc::default(),
            Arc::default(),
            || {
                opened.set(Some(Instant::now()));
                eprintln!("LIVE listening");
                Ok(())
            },
            |_| {},
            |_| {},
            |text, _, _, _| {
                cues += 1;
                let at = opened.get().unwrap().elapsed().as_secs_f32();
                // The person consented to see their own words in this test run only.
                eprintln!("LIVE {at:>5.1}s  {text}");
                Ok(())
            },
        );
        stopper.join().unwrap();
        assert_eq!(result, Err("cancelled"));
        assert!(cues > 0, "no captions while the person spoke");
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "plays two speech clips through ffplay, needs Ribbon 1 and the local worker"]
    fn app_captions_show_only_the_chosen_player_and_end_when_it_closes() {
        use crate::{app_audio::tests::Player, settings::Device};
        use std::{env, path::PathBuf, sync::mpsc};
        let clip = |name: &str| env::var(name).unwrap();
        let mut engines =
            EngineBank::new(PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice"));
        engines.isolate_gpu(PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()));
        let engines = Arc::new(engines);
        let settings = Settings {
            local_model: "ribbon-1".into(),
            device: Device::Cpu,
            ..Default::default()
        };
        // Ribbon reads the short Russian clip as "deepgram" alone. Only the English clip
        // says "testing voice typer", so those words mark English audio in the captions.
        for (wanted, other, english) in [
            ("AERRA_SPEECH_EN_WAV", "AERRA_SPEECH_RU_WAV", true),
            ("AERRA_SPEECH_RU_WAV", "AERRA_SPEECH_EN_WAV", false),
        ] {
            let mut target = Player::spawn(&["-loop", "0", &clip(wanted)]);
            let _other = Player::spawn(&["-loop", "0", &clip(other)]);
            let source = Source::App(target.app().id);
            let cancel = Arc::new(AtomicBool::new(false));
            let (cues, received) = mpsc::channel();
            let worker = {
                let (engines, settings, cancel) = (engines.clone(), settings.clone(), cancel.clone());
                std::thread::spawn(move || {
                    run(&source, &engines, &settings, cancel.clone(), cancel, Arc::default(), Arc::default(), || Ok(()), |_| {}, |_| {}, |text, _, _, _| {
                        cues.send(text).map_err(|_| "cancelled")
                    })
                })
            };
            let mut text = String::new();
            while let Ok(cue) = received.recv_timeout(Duration::from_secs(20)) {
                text.push_str(&cue);
                text.push(' ');
                if text.chars().filter(|c| c.is_alphabetic()).count() >= 60 {
                    break;
                }
            }
            let text = text.to_lowercase();
            let marked = ["testing", "voice", "typer"]
                .iter()
                .filter(|word| text.contains(*word))
                .count();
            eprintln!("{wanted}: {marked} English marker words");
            assert!(text.contains("deepgram"), "no captions from the chosen player");
            assert_eq!(marked > 0, english, "captions came from the wrong player");
            target.kill();
            assert_eq!(worker.join().unwrap(), Err("app_closed"));
            drop(received);
        }
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "needs AERRA_SHORT_SPEECH_PCM, AERRA_CAPTION_MODEL (installed) and the user's settings"]
    fn caption_session_with_a_chosen_model_and_language_recognizes_speech() {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice");
        let bytes = std::fs::read(env::var_os("AERRA_SHORT_SPEECH_PCM").unwrap()).unwrap();
        let mut samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        samples.extend([0.0; audio::SAMPLE_RATE as usize]);
        let mut engines = EngineBank::new(dir.clone());
        if let Some(worker) = env::var_os("AERRA_TEST_BINARY") {
            engines.isolate_gpu(PathBuf::from(worker));
        }
        // The user's saved settings, with the session choices start_captions applies.
        let mut settings: Settings = serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
        settings.engine = Engine::Local;
        settings.device = crate::settings::Device::Cpu;
        settings.local_model = env::var("AERRA_CAPTION_MODEL").unwrap();
        settings.language = env::var("AERRA_CAPTION_LANGUAGE").unwrap_or_else(|_| "auto".into());
        let cancel = Arc::new(AtomicBool::new(false));
        engines.caption_engine(&cancel).unwrap().is_ready(&Session::new(&settings, cancel.clone()).settings).unwrap();
        let mut session = Session::new(&settings, cancel.clone());
        session.playback = true;
        engines.caption_engine(&cancel).unwrap().finalize(&[0.0; 4000], &session.settings, cancel.clone()).unwrap();
        let mut text = String::new();
        for chunk in samples.chunks(713) {
            session.feed(chunk, &engines, &mut |t, _, _, _| { text.push_str(&t); Ok(()) }).unwrap();
        }
        assert!(text.chars().filter(|c| c.is_alphabetic()).count() >= 4);
        if env::var_os("AERRA_COMPARE_LEVELS").is_some() {
            for factor in [0.1, 0.01, 0.001] {
                let mut next = Session::new(&settings, cancel.clone());
                next.playback = true;
                let mut result = String::new();
                for chunk in samples.chunks(713) {
                    let scaled: Vec<_> = chunk.iter().map(|x| x * factor).collect();
                    next.feed(&scaled, &engines, &mut |t, _, _, _| { result.push_str(&t); Ok(()) }).unwrap();
                }
                assert!(text == result, "caption changed at scale {factor}");
            }
            // Reuse the original session after its trailing pause and a volume drop.
            let mut quiet = String::new();
            for chunk in samples.chunks(713) {
                let scaled: Vec<_> = chunk.iter().map(|x| x * 0.001).collect();
                session.feed(&scaled, &engines, &mut |t, _, _, _| { quiet.push_str(&t); Ok(()) }).unwrap();
            }
            assert!(text == quiet, "caption changed after a volume drop");
        }
    }

    #[test]
    #[ignore = "requires synthetic 16 kHz mono f32, Ribbon 1 and the local worker"]
    fn caption_fixture_reaches_local_worker_without_a_microphone() {
        use crate::settings::Device;
        use std::{env, path::PathBuf};
        let bytes = std::fs::read(env::var_os("AERRA_SHORT_SPEECH_PCM").unwrap()).unwrap();
        let mut samples: Vec<_> = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        samples.extend([0.0; audio::SAMPLE_RATE as usize]);
        let mut engines =
            EngineBank::new(PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice"));
        engines.isolate_gpu(PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()));
        let settings = Settings {
            local_model: "ribbon-1".into(),
            device: Device::Cpu,
            ..Default::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        // Cancel after the worker starts loading. A fresh request must still be usable.
        let interrupted = Arc::new(AtomicBool::new(false));
        let result = engines
            .caption_engine(&interrupted)
            .unwrap()
            .finalize_with_progress(&samples, &settings, interrupted.clone(), &mut |loading| {
                if loading {
                    interrupted.store(true, Ordering::Release);
                }
            });
        assert!(interrupted.load(Ordering::Acquire));
        assert!(matches!(result, Err("cancelled")));
        let mut session = Session::new(&settings, cancel.clone());
        let mut letters = 0;
        let mut digits = 0;
        for chunk in samples.chunks(713) {
            session
                .feed(chunk, &engines, &mut |text, _, _, _| {
                    // A standalone number is a valid cue. Require actual words across the clip.
                    letters += text.chars().filter(|c| c.is_alphabetic()).count();
                    digits += text.chars().filter(|c| c.is_ascii_digit()).count();
                    Ok(())
                })
                .unwrap();
        }
        assert!(letters >= 4, "letters={letters}, digits={digits}");
        cancel.store(true, Ordering::Release);
        assert_eq!(
            session.feed(&samples, &engines, &mut |_, _, _, _| panic!("late caption")),
            Err("cancelled")
        );
    }
}

#[cfg(all(test, windows))]
mod p0;

#[cfg(test)]
mod noise_tests;
