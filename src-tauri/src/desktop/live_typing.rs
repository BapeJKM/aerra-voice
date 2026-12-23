#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_draft_survives_a_middle_chunk_edit() {
        let mut output = Output::default();
        let s = Settings::default();
        for phrase in ["Начало.", "Скрипт на питоне.", "", "Конец."] {
            let next = output.apply_profile(phrase.into(), crate::desktop::profile::Profile::Chat, &s);
            if !next.is_empty() {
                output.text.push_str(separator(&output.text, &next));
                output.text.push_str(&next);
            }
        }
        assert_eq!(output.text, "Начало. Скрипт на Python. Конец.");
        assert_eq!(output.before_profile.as_deref(), Some("Начало. Скрипт на питоне. Конец."));
    }

    #[test]
    fn only_a_cloud_editor_edits_live_phrases() {
        let mut s = Settings::default();
        s.ai_cleanup.enabled = true;
        s.ai_cleanup.local_model = Some("edit-ow-2".into());
        let draft = draft_settings(s.clone());
        assert!(!draft.ai_cleanup.enabled);
        assert_eq!(draft.engine, s.engine);
        // Without the per-phrase edit the cut is the plain one: short pauses end a phrase.
        assert!(!Endpoint::for_settings(&draft).editing);

        s.ai_cleanup.local_model = None;
        let draft = draft_settings(s.clone());
        assert_eq!(draft, s);
        assert!(Endpoint::for_settings(&draft).editing);
    }

    #[test]
    fn caption_memory_breaks_once_per_long_audio_gap() {
        let mut p=Phrases::new(&Settings::default());
        let second=audio::SAMPLE_RATE as usize / FRAME_SIZE;
        for epoch in 0..2 {
            p.observe_voice(true);
            for _ in 0..second { p.observe_voice(false); }
            assert_eq!(p.context_epoch,epoch);
            for _ in 0..second*8 { p.observe_voice(false); }
            assert_eq!(p.context_epoch,epoch+1);
        }
    }

    #[test]
    fn caption_groups_follow_audio_pauses_not_chunk_boundaries() {
        let mut phrases = Phrases::new(&Settings::default());
        let silence = audio::SAMPLE_RATE as usize * 640 / 1000;
        for _ in 0..2 {
            for _ in 0..silence / FRAME_SIZE - 1 {
                phrases.observe_voice(false);
            }
            assert_eq!(phrases.speech_group(), 0);
            phrases.observe_voice(true);
        }
        let cancel = AtomicBool::new(false);
        for _ in 0..3 {
            for chunk in vec![0.0; silence].chunks(713) {
                phrases.push(chunk);
                assert!(phrases.next(&cancel).unwrap().is_none());
            }
            assert_eq!(phrases.speech_group(), 1);
        }
        phrases.observe_voice(true);
        for _ in 0..silence / FRAME_SIZE {
            phrases.observe_voice(false);
        }
        assert_eq!(phrases.speech_group(), 2);
    }

    #[test]
    fn playback_pause_resets_gain_without_amplifying_silence() {
        let cancel = AtomicBool::new(false);
        let mut phrases = Phrases::new(&Settings::default());
        phrases.playback_peak = 0.7;
        phrases.push(&[0.0; FRAME_SIZE * 40]);
        assert!(phrases.next_frame(&cancel, true).unwrap().is_none());
        assert_eq!(phrases.playback_peak, 0.0);
        assert_eq!(phrases.speech_group(), 1);
    }

    #[test]
    fn caption_activity_requires_sustained_speech_and_stops_on_quiet() {
        let mut phrases = Phrases::new(&Settings::default());
        for _ in 0..MIN_VOICE_FRAMES {
            assert!(!phrases.speech_in_progress());
            phrases.endpoint.push(true);
        }
        assert!(phrases.speech_in_progress());
        phrases.endpoint.push(false);
        assert!(!phrases.speech_in_progress());
    }

    #[test]
    fn local_caption_boundaries_keep_word_fragments_together() {
        let mut settings = Settings {
            engine: Engine::Local,
            local_model: crate::engines::GIGAAM_ID.into(),
            caption_session: true,
            ..Default::default()
        };
        let mut ep = Endpoint::for_settings(&settings);
        for _ in 0..30 { assert!(!ep.push(true)); }
        for _ in 0..7 { assert!(!ep.push(false)); }
        assert!(!ep.push(true));
        for _ in 0..7 { assert!(!ep.push(false)); }
        assert!(ep.push(false));
        // A longer segment can close on a shorter pause, but not one frame early.
        for (speech, ends) in [(76, false), (77, true)] {
            let mut segment = Endpoint::for_settings(&settings);
            for _ in 0..speech { assert!(!segment.push(true)); }
            for _ in 1..PAUSE_FRAMES { assert!(!segment.push(false)); }
            assert_eq!(segment.push(false), ends);
        }
        let mut continuous = Endpoint::for_settings(&settings);
        for _ in 1..HARD_LIMIT_FRAMES { assert!(!continuous.push(true)); }
        assert!(continuous.push(true));
        settings.caption_session = false;
        let mut dictation = Endpoint::for_settings(&settings);
        for _ in 0..30 { assert!(!dictation.push(true)); }
        for _ in 1..PAUSE_FRAMES { assert!(!dictation.push(false)); }
        assert!(dictation.push(false));
    }

    #[test]
    fn cpu_whisper_captions_keep_short_pauses_and_bound_continuous_speech() {
        let s = Settings { caption_session:true, device:crate::settings::Device::Cpu, ..Default::default() };
        let mut ep = Endpoint::for_settings(&s);
        for _ in 0..60 { assert!(!ep.push(true)); }
        for _ in 0..19 { assert!(!ep.push(false)); }
        assert!(ep.push(false));
        let mut ep = Endpoint::for_settings(&s);
        for _ in 1..240 { assert!(!ep.push(true)); }
        assert!(ep.push(true));
    }

    #[test]
    fn cut_requires_speech_then_pause_or_the_duration_limit() {
        let mut endpoint = Endpoint::default();
        for _ in 0..PAUSE_FRAMES * 2 {
            assert!(!endpoint.push(false));
        }
        for _ in 0..MIN_VOICE_FRAMES {
            assert!(!endpoint.push(true));
        }
        assert!(!endpoint.push(false));
        assert!(!endpoint.push(false));
        assert!(endpoint.push(false));

        let mut endpoint = Endpoint::default();
        for _ in 1..HARD_LIMIT_FRAMES {
            assert!(!endpoint.push(true));
        }
        assert!(endpoint.push(true));

        let mut endpoint = Endpoint::default();
        for _ in 0..MAX_SEGMENT_FRAMES {
            assert!(!endpoint.push(true));
        }
        assert!(endpoint.push(false));
    }

    #[test]
    fn continuous_cut_selects_a_quiet_frame_and_keeps_all_samples() {
        let mut audio = vec![0.4; HARD_LIMIT_FRAMES * FRAME_SIZE];
        let quiet = audio.len() - 12 * FRAME_SIZE;
        audio[quiet - FRAME_SIZE..quiet].fill(0.01);
        assert_eq!(quiet_boundary(&audio), quiet);
    }

    #[test]
    fn continuous_speech_never_waits_for_stop() {
        for engine in [Engine::Local, Engine::Openrouter] {
            for editing in [false, true] {
                let mut s = Settings {
                    engine,
                    ..Default::default()
                };
                s.ai_cleanup.enabled = editing;
                let mut ep = Endpoint::for_settings(&s);
                for _ in 1..HARD_LIMIT_FRAMES {
                    assert!(!ep.push(true));
                }
                assert!(ep.push(true));
                let mut ep = Endpoint::for_settings(&s);
                for _ in 0..55 {
                    assert!(!ep.push(true));
                }
                assert!((0..10).any(|_| ep.push(false)));
            }
        }
    }

    #[test]
    fn live_output_records_only_successful_writes() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut typing = Typing::new(
            Settings::default(),
            BTreeMap::new(),
            cancelled.clone(),
            None,
        );
        let mut typed = String::new();
        for part in ["Hello", ",", "world!", ""] {
            typing
                .append(part, |chunk| {
                    typed.push_str(chunk);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(typed, "Hello, world!");
        assert_eq!(
            typing.append("lost", |_| Err("injection_focus_changed")),
            Err("injection_focus_changed")
        );
        cancelled.store(true, Ordering::Release);
        assert_eq!(
            typing.append("late", |_| panic!("cancelled write")),
            Err("cancelled")
        );
        assert_eq!(typing.output.text, typed);
    }

    #[test]
    fn a_refused_short_phrase_goes_again_with_the_next_one() {
        let mut held = vec![0.1, 0.2];
        assert_eq!(join_held(&mut held, vec![0.3]), [0.1, 0.2, 0.3]);
        assert!(held.is_empty());
        assert_eq!(join_held(&mut held, vec![0.4]), [0.4]);
        // The shortest cloud phrase is far below the limit, so it is held and not fatal.
        assert!(CLOUD_MIN_SEGMENT_FRAMES * FRAME_SIZE < HELD_LIMIT);
    }

    #[test]
    fn speech_after_a_window_change_is_kept_apart() {
        let mut output = Output { text: "Typed already.".into(), ..Default::default() };
        assert_eq!(output.whole(), "Typed already.");
        output.set_aside("injection_focus_changed", "Said");
        output.set_aside("", "");
        output.set_aside("", ", then more.");
        assert_eq!(
            output.undelivered,
            Some(("injection_focus_changed", "Said, then more.".into()))
        );
        assert_eq!(output.text, "Typed already.");
        assert_eq!(output.whole(), "Typed already. Said, then more.");
    }

    #[test]
    fn text_chunks_add_spacing_without_rewriting_previous_output() {
        assert_eq!(separator("", "Hello"), "");
        assert_eq!(separator("Hello", "world"), " ");
        assert_eq!(separator("Hello", ", world"), "");
        assert_eq!(separator("Open (", "bracket)"), "");
        assert_eq!(separator("Hello\n", "world"), "");
    }

    #[test]
    fn cloud_chunk_waits_for_a_short_upload_window_without_discarding_voice() {
        let mut endpoint = Endpoint::for_engine(Engine::Openrouter);
        for _ in 0..MIN_VOICE_FRAMES {
            assert!(!endpoint.push(true));
        }
        for _ in MIN_VOICE_FRAMES..CLOUD_MIN_SEGMENT_FRAMES - 1 {
            assert!(!endpoint.push(false));
        }
        assert!(endpoint.push(false));
        assert_eq!(endpoint.voice, MIN_VOICE_FRAMES);
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "requires a synthetic two-phrase fixture, Ribbon 1, OpenWhispr 2B and the local binaries"]
    fn local_edited_phrases_reach_output_before_stop() {
        use super::super::editor::Editor;
        use crate::{engines::EngineBank, models::ModelStore, postprocess, settings::Device};
        use std::{env, path::PathBuf};
        let root = PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice");
        let store = ModelStore::new(root.join("models"));
        let mut engines = EngineBank::new(root);
        engines.isolate_gpu(PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()));
        let mut editor = Editor::default();
        let mut settings = Settings {
            local_model: "ribbon-1".into(),
            device: if env::var_os("AERRA_TEST_GPU").is_some() {
                Device::Gpu
            } else {
                Device::Cpu
            },
            language: "en".into(),
            ..Default::default()
        };
        settings.ai_cleanup.enabled = true;
        settings.ai_cleanup.local_model = Some("edit-ow-2".into());
        let cancel = Arc::new(AtomicBool::new(false));
        let mut typing = Typing::new(settings, BTreeMap::new(), cancel.clone(), None);
        let data = std::fs::read(env::var_os("AERRA_TWO_PHRASES_PCM").unwrap()).unwrap();
        let audio: Vec<_> = data
            .chunks_exact(4)
            .map(|x| f32::from_le_bytes(x.try_into().unwrap()))
            .collect();
        let mut speech = vec![];
        let mut editing = vec![];
        let window = env::var("AERRA_TEST_WINDOW")
            .ok()
            .map(|s| s.parse::<usize>().unwrap());
        let mut writes = vec![];
        let mut stream = audio.clone();
        if window.is_some() {
            // Concatenate speech without the long pause or trailing silence.
            stream = audio[..32000].repeat(5);
            engines.finalize(&[0.0; 4000], &typing.settings).unwrap();
            editor
                .prepare(&store, "edit-ow-2", &typing.settings, &cancel, |_| {})
                .unwrap();
            println!("stream-ready");
        }
        let started = std::time::Instant::now();
        for (index, samples) in stream.chunks(700).enumerate() {
            if window.is_some() {
                let due = Duration::from_secs_f64(((index * 700 + samples.len()) as f64) / 16000.);
                thread::sleep(due.saturating_sub(started.elapsed()));
            }
            typing
                .feed(samples, |t, mut clip| {
                    let s = &t.settings;
                    audio::gain(&mut clip, &s.gain);
                    let raw = engines
                        .finalize_with_progress(&clip, s, cancel.clone(), &mut |on| {
                            speech.push(on)
                        })?
                        .text;
                    let (text, _, failed) =
                        postprocess::process(raw, s, &t.variants, &cancel, |input| {
                            editor
                                .edit(&store, "edit-ow-2", input, s, &cancel, false, |on| {
                                    editing.push(on)
                                })
                                .ok()
                        });
                    assert!(!failed);
                    t.append(&text, |chunk| {
                        if window.is_some() {
                            inject::type_live(window, chunk, &cancel)?;
                            println!("write-ms {}", started.elapsed().as_millis());
                        }
                        writes.push(chunk.to_string());
                        Ok(())
                    })
                })
                .unwrap();
        }
        if window.is_some() {
            assert!(writes.len() >= 2);
            println!("stream-stop");
            return;
        }
        assert_eq!(writes.len(), 2);
        assert_eq!(speech, [true, false]);
        assert_eq!(editing, [true, false]);
        typing
            .flush(|_, _| panic!("duplicate final write"))
            .unwrap();
        assert!(typing.output.text == writes.concat());
    }

    /// Writes what live typing sends to the recognizer: one file per phrase, next to the recordings.
    #[test]
    #[ignore = "requires AERRA_CLIPS: a folder of *.f32 recordings, 16 kHz mono"]
    fn cut_recordings_into_phrases() {
        let folder = std::path::PathBuf::from(std::env::var_os("AERRA_CLIPS").expect("folder"));
        for file in std::fs::read_dir(&folder).unwrap().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")) {
            let audio: Vec<f32> = std::fs::read(&file).unwrap().chunks_exact(4).map(|x| f32::from_le_bytes(x.try_into().unwrap())).collect();
            let mut typing = Typing::new(Settings::default(), BTreeMap::new(), Arc::new(AtomicBool::new(false)), None);
            let mut phrases: Vec<Vec<f32>> = Vec::new();
            for samples in audio.chunks(FRAME_SIZE * 24) {
                typing.feed(samples, |_, clip| { phrases.push(clip); Ok(()) }).unwrap();
            }
            typing.flush(|_, clip| { phrases.push(clip); Ok(()) }).unwrap();
            for (i, clip) in phrases.iter().enumerate() {
                let bytes: Vec<u8> = clip.iter().flat_map(|x| x.to_le_bytes()).collect();
                std::fs::write(file.with_extension(format!("part{i}")), bytes).unwrap();
            }
            println!("{} seconds {:.2} speech {} phrases {:?}", file.file_name().unwrap().to_string_lossy(), audio.len() as f32 / 16000.,
                audio::has_speech(&audio, || false), phrases.iter().map(|p| p.len() / 16).collect::<Vec<_>>());
        }
    }

    #[test]
    #[ignore = "requires AERRA_SHORT_SPEECH_PCM: one phrase, 16 kHz mono float32 speech"]
    fn speech_is_emitted_during_capture_and_the_last_phrase_flushes_once() {
        let file = std::env::var_os("AERRA_SHORT_SPEECH_PCM").expect("speech fixture path");
        let clip = std::fs::read(file).expect("speech fixture");
        let phrase: Vec<_> = clip
            .chunks_exact(4)
            .map(|sample| f32::from_le_bytes(sample.try_into().expect("four sample bytes")))
            .collect();
        for editing in [false, true] {
            let mut settings = Settings::default();
            settings.ai_cleanup.enabled = editing;
            settings.ai_cleanup.local_model = Some("edit-ow-2".into());
            let mut typing = Typing::new(
                settings,
                BTreeMap::new(),
                Arc::new(AtomicBool::new(false)),
                None,
            );
            let mut emitted = Vec::new();
            for samples in phrase.chunks(700) {
                typing
                    .feed(samples, |_, audio| {
                        emitted.push(audio);
                        Ok(())
                    })
                    .unwrap();
            }
            typing
                .feed(&[0.0; 16_000], |_, audio| {
                    emitted.push(audio);
                    Ok(())
                })
                .unwrap();
            assert_eq!(emitted.len(), 1, "first phrase committed before stop");

            let last_signal = phrase
                .iter()
                .rposition(|sample| sample.abs() > 0.015)
                .expect("spoken phrase");
            for samples in phrase[..=last_signal].chunks(700) {
                typing
                    .feed(samples, |_, audio| {
                        emitted.push(audio);
                        Ok(())
                    })
                    .unwrap();
            }
            assert_eq!(emitted.len(), 1, "no second phrase before the final pause");
            typing
                .flush(|_, audio| {
                    emitted.push(audio);
                    Ok(())
                })
                .unwrap();
            assert_eq!(emitted.len(), 2, "the final phrase is emitted once at stop");
            typing.flush(|_, _| panic!("duplicate tail")).unwrap();
        }
    }
}
use super::core::Core;
use crate::{
    audio, inject,
    settings::{Engine, Settings},
};
use earshot::{Detector, FRAME_SIZE};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Weak,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

// Three 16 ms frames avoid cutting at a single drop in the voice score.
const PAUSE_FRAMES: usize = 3;
const MIN_VOICE_FRAMES: usize = 4;
const MAX_SEGMENT_FRAMES: usize = 80;
const HARD_LIMIT_FRAMES: usize = 144;
const PRE_CONTEXT_FRAMES: usize = 8;
// Let short cloud phrases include a little context and bound the request rate.
const CLOUD_MIN_SEGMENT_FRAMES: usize = 30;
// A provider can refuse a short phrase. Up to this length it waits for the next one and goes
// again with it; a longer refused phrase means that the request itself is wrong.
const HELD_LIMIT: usize = audio::SAMPLE_RATE as usize * 4;

#[derive(Default, Clone)]
struct Endpoint {
    frames: usize,
    voice: usize,
    quiet: usize,
    min_frames: usize,
    batch: bool,
    automatic_captions: bool,
    editing: bool,
}

impl Endpoint {
    fn for_engine(engine: Engine) -> Self {
        let min_frames = if engine == Engine::Openrouter {
            CLOUD_MIN_SEGMENT_FRAMES
        } else {
            0
        };
        Self {
            min_frames,
            ..Self::default()
        }
    }

    fn for_settings(s: &Settings) -> Self {
        let mut endpoint = Self::for_engine(s.engine);
        // CPU Whisper pays an encoder pass for every phrase. Batch short pauses
        // while keeping the low-latency endpoints for dictation and fast models.
        endpoint.batch = s.caption_session && s.engine == Engine::Local
            && s.device == crate::settings::Device::Cpu
            && !crate::engines::automatic_language(&s.local_model);
        endpoint.automatic_captions = s.caption_session && s.engine == Engine::Local
            && crate::engines::automatic_language(&s.local_model);
        if s.ai_cleanup.enabled {
            // Prefer a short pause. Bound request frequency for brief hesitations.
            endpoint.editing = true;
            endpoint.min_frames = 48;
        }
        endpoint
    }

    fn push(&mut self, voice: bool) -> bool {
        if !voice && self.voice == 0 {
            return false;
        }
        self.frames += 1;
        if voice {
            self.voice += 1;
            self.quiet = 0;
        } else {
            self.quiet += 1;
        }
        // Automatic language recognition needs enough speech to distinguish
        // languages. A short gap inside a word must not start a new detection.
        if self.automatic_captions {
            return self.quiet >= 8
                || (self.frames >= MAX_SEGMENT_FRAMES && self.quiet >= PAUSE_FRAMES)
                || self.frames >= HARD_LIMIT_FRAMES;
        }
        if self.batch {
            return self.quiet >= 20 || (self.frames >= 180 && self.quiet > 0) || self.frames >= 240;
        }
        (self.quiet >= if self.editing { 9 } else { PAUSE_FRAMES }
            && self.frames >= self.min_frames)
            || (self.quiet >= if self.editing { 3 } else { 1 } && self.frames >= MAX_SEGMENT_FRAMES)
            || self.frames >= HARD_LIMIT_FRAMES
    }
}

#[derive(Default)]
pub struct Output {
    pub text: String,
    pub before_profile: Option<String>,
    pub cpu_fallback: bool,
    /// Why typing stopped before the speech did, and what was said since. The
    /// window or the field changed: nothing may be typed there, but the words
    /// must not be lost either.
    pub undelivered: Option<(&'static str, String)>,
    /// What went wrong without stopping the dictation: a phrase was left without AI cleanup, or the
    /// provider refused the last one. Shown once, after the text is in place.
    pub notice: Option<&'static str>,
}

impl Output {
    /// Everything that was said, typed or not.
    pub fn whole(&self) -> String {
        let rest = self.undelivered.as_ref().map_or("", |(_, rest)| rest);
        format!("{}{}{rest}", self.text, if rest.is_empty() { "" } else { separator(&self.text, rest) })
    }

    // Once a phrase is missing from the field, later ones stay out of it too.
    fn set_aside(&mut self, code: &'static str, text: &str) {
        let (_, rest) = self.undelivered.get_or_insert((code, String::new()));
        if !text.is_empty() {
            rest.push_str(separator(rest, text));
            rest.push_str(text);
        }
    }

    // Allocate a second draft only from the first changed chunk onwards.
    fn apply_profile(&mut self, text: String, profile: super::profile::Profile, settings: &Settings) -> String {
        let edit = profile.correct(&text, settings);
        if edit.is_some() && self.before_profile.is_none() {
            self.before_profile = Some(self.text.clone());
        }
        if let Some(original) = self.before_profile.as_mut().filter(|_| !text.is_empty()) {
            original.push_str(separator(original, &text));
            original.push_str(&text);
        }
        edit.unwrap_or(text)
    }
}

type Result<T> = std::result::Result<T, &'static str>;

const FRONT_RETURNS: Duration = Duration::from_millis(700);

pub struct LiveTyping {
    final_audio: mpsc::Sender<Vec<f32>>,
    worker: JoinHandle<Result<Output>>,
}

impl LiveTyping {
    pub fn start(
        core: Weak<Core>,
        generation: u64,
        target: Option<usize>,
        destination: super::destination::Destination,
        settings: Settings,
        variants: BTreeMap<String, Vec<String>>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        let (final_audio, tail) = mpsc::channel::<Vec<f32>>();
        // A cloud editor sees only the current phrase. The local editor is slower than speech: it
        // queued the phrases, so the text only appeared after the user stopped. With it the raw
        // recognition is typed until a local edit replaces the draft on stop.
        // An assembled local edit gets one terminology pass on stop.
        let profile = if settings.ai_cleanup.enabled && settings.ai_cleanup.local_model.is_some() {
            super::profile::Profile::Unknown
        } else {
            destination.profile(&settings.translate.layout_exclusions)
        };
        let settings = draft_settings(settings);
        let worker = thread::spawn(move || {
            // One ordered writer allows recognition of the next phrase during editing.
            // Backpressure keeps both memory and the number of pending requests bounded.
            let (send, receive) = mpsc::sync_channel::<String>(1);
            let mut session =
                Typing::new(settings.clone(), BTreeMap::new(), cancelled.clone(), target);
            let output_core = core.clone();
            let writer = thread::spawn(move || {
                let mut writer = Typing::new(settings, variants, cancelled, target);
                for text in receive {
                    let app = output_core.upgrade().ok_or("cancelled")?;
                    if let Err(code) = writer.write_transcript(&app, text, &destination, profile) {
                        if code != "cancelled" {
                            app.live_failed(generation, code);
                        }
                        return Err(code);
                    }
                }
                Ok(writer.output)
            });
            let result = session.capture(&core, tail, send);
            if let Err(code) = result {
                if code != "cancelled" {
                    if let Some(app) = core.upgrade() {
                        app.live_failed(generation, code);
                    }
                }
                let _ = writer.join();
                return Err(code);
            }
            let mut output = writer.join().map_err(|_| "recognition_failed")??;
            output.cpu_fallback = session.output.cpu_fallback;
            output.notice = session.output.notice.or(output.notice);
            Ok(output)
        });
        Self {
            final_audio,
            worker,
        }
    }

    pub fn finish(self, audio: Vec<f32>) -> Result<Output> {
        let _ = self.final_audio.send(audio);
        self.worker.join().map_err(|_| "recognition_failed")?
    }
}

struct Typing {
    settings: Settings,
    variants: BTreeMap<String, Vec<String>>,
    cancelled: Arc<AtomicBool>,
    target: Option<usize>,
    output: Output,
    phrases: Phrases,
    held: Vec<f32>,
}

// Only acoustic state is shared with captions. No editor, injection target or transcript.
pub(super) struct Phrases {
    quiet_samples: usize,
    speech_group: u64,
    pub(super) context_epoch: u64,
    detector: Detector,
    playback_peak: f32,
    initial: Endpoint,
    endpoint: Endpoint,
    pending: Vec<f32>,
    processed: usize,
}

impl Typing {
    fn new(
        settings: Settings,
        variants: BTreeMap<String, Vec<String>>,
        cancelled: Arc<AtomicBool>,
        target: Option<usize>,
    ) -> Self {
        let phrases = Phrases::new(&settings);
        Self {
            settings,
            variants,
            cancelled,
            target,
            output: Output::default(),
            phrases,
            held: Vec::new(),
        }
    }

    fn feed(
        &mut self,
        samples: &[f32],
        mut emit: impl FnMut(&mut Self, Vec<f32>) -> Result<()>,
    ) -> Result<()> {
        self.phrases.push(samples);
        while let Some(audio) = self.phrases.next(&self.cancelled)? {
            emit(self, audio)?;
        }
        Ok(())
    }

    fn flush(&mut self, emit: impl FnOnce(&mut Self, Vec<f32>) -> Result<()>) -> Result<()> {
        if let Some(audio) = self.phrases.flush(&self.cancelled)? {
            emit(self, audio)?;
        }
        Ok(())
    }
}

impl Phrases {
    pub(super) fn new(settings: &Settings) -> Self {
        let initial = Endpoint::for_settings(settings);
        Self {
            quiet_samples: 0,
            speech_group: 0,
            context_epoch: 0,
            detector: Detector::default(),
            playback_peak: 0.0,
            endpoint: initial.clone(),
            initial,
            pending: Vec::new(),
            processed: 0,
        }
    }

    // Unlike the short recognition endpoint, this pause spans multiple chunks and
    // survives draining the pre-context buffer. Count each detector frame only once.
    fn observe_voice(&mut self, voice: bool) {
        const PAUSE: usize = audio::SAMPLE_RATE as usize * 640 / 1000;
        if voice {
            self.quiet_samples = 0;
        } else {
            // The visual block breaks sooner than the translation topic.
            const LONG: usize = audio::SAMPLE_RATE as usize * 4;
            let old = self.quiet_samples;
            self.quiet_samples = (old + FRAME_SIZE).min(LONG);
            if old < PAUSE && self.quiet_samples >= PAUSE {
                self.speech_group += 1;
            }
            if old < LONG && self.quiet_samples >= LONG {
                self.context_epoch += 1;
            }
        }
    }

    pub(super) fn speech_group(&self) -> u64 {
        self.speech_group
    }

    pub(super) fn speech_in_progress(&self) -> bool {
        self.endpoint.voice >= MIN_VOICE_FRAMES && self.endpoint.quiet == 0
    }

    pub(super) fn buffered_samples(&self) -> usize {
        self.pending.len()
    }

    pub(super) fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
    }

    pub(super) fn next(&mut self, cancelled: &AtomicBool) -> Result<Option<Vec<f32>>> {
        self.next_frame(cancelled, false)
    }

    pub(super) fn next_frame(&mut self, cancelled: &AtomicBool, playback: bool) -> Result<Option<Vec<f32>>> {
        while self.pending.len() >= self.processed + FRAME_SIZE {
            if cancelled.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            let end = self.processed + FRAME_SIZE;
            let frame = &self.pending[self.processed..end];
            let mut scaled = [0.0; FRAME_SIZE];
            let detection = if playback {
                // A quiet stream must reach voice detection before phrase-level gain.
                // Keep the original samples and let recent peaks decay across frames.
                let peak = frame.iter().fold(0.0f32, |p, x| p.max(x.abs()));
                self.playback_peak = (self.playback_peak * 0.94).max(peak);
                if (1e-5..0.03).contains(&self.playback_peak) {
                    let gain = 0.03 / self.playback_peak;
                    for (dst, sample) in scaled.iter_mut().zip(frame) {
                        *dst = sample * gain;
                    }
                    &scaled[..]
                } else {
                    frame
                }
            } else {
                frame
            };
            let voice = self.detector.predict(detection).is_voice();
            self.processed = end;
            let previous_group = self.speech_group;
            self.observe_voice(voice);
            if playback && self.speech_group != previous_group {
                // A new speaker or clip may be much quieter after a pause.
                self.playback_peak = 0.0;
                self.detector = Detector::default();
            }
            if self.endpoint.push(voice) {
                // In uninterrupted speech split at the quietest nearby frame. Reprocess the
                // retained suffix as part of the next phrase without feeding the detector twice.
                let cut = if self.endpoint.frames >= HARD_LIMIT_FRAMES && self.endpoint.quiet == 0 {
                    quiet_boundary(&self.pending[..end])
                } else {
                    end
                };
                let audio = self.pending.drain(..cut).collect();
                let endpoint = std::mem::replace(&mut self.endpoint, self.initial.clone());
                self.processed = end - cut;
                self.endpoint.frames = self.processed / FRAME_SIZE;
                self.endpoint.voice = self.endpoint.frames;
                if endpoint.voice >= MIN_VOICE_FRAMES {
                    return Ok(Some(audio));
                }
            } else if self.endpoint.voice == 0 && end > FRAME_SIZE * PRE_CONTEXT_FRAMES {
                let drop = end - FRAME_SIZE * PRE_CONTEXT_FRAMES;
                self.pending.drain(..drop);
                self.processed -= drop;
            }
        }
        Ok(None)
    }

    fn flush(&mut self, cancelled: &AtomicBool) -> Result<Option<Vec<f32>>> {
        let audio = std::mem::take(&mut self.pending);
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let tail = &audio[self.processed..];
        if !tail.is_empty() {
            let mut last = [0.0; FRAME_SIZE];
            last[..tail.len()].copy_from_slice(tail);
            self.endpoint.push(self.detector.predict(last).is_voice());
        }
        self.processed = 0;
        let endpoint = std::mem::replace(&mut self.endpoint, self.initial.clone());
        Ok((endpoint.voice >= MIN_VOICE_FRAMES).then_some(audio))
    }
}

impl Typing {
    fn capture(
        &mut self,
        core: &Weak<Core>,
        tail: mpsc::Receiver<Vec<f32>>,
        send: mpsc::SyncSender<String>,
    ) -> Result<()> {
        let mut offset = 0;
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            let app = core.upgrade().ok_or("cancelled")?;
            let emit = |t: &mut Self, audio| t.recognize(&app, audio, &send);
            match tail.recv_timeout(Duration::from_millis(16)) {
                Ok(audio) => {
                    for chunk in audio
                        .get(offset..)
                        .unwrap_or_default()
                        .chunks(FRAME_SIZE * 24)
                    {
                        self.feed(chunk, emit)?;
                    }
                    self.flush(emit)?;
                    if !self.held.is_empty() {
                        self.output.notice = Some("request_rejected");
                    }
                    return Ok(());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("cancelled"),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let chunk = app.audio.recording_chunk(offset, FRAME_SIZE * 24);
                    offset += chunk.len();
                    self.feed(&chunk, emit)?;
                }
            }
        }
    }

    fn recognize(
        &mut self,
        core: &Core,
        audio: Vec<f32>,
        send: &mpsc::SyncSender<String>,
    ) -> Result<()> {
        let said = join_held(&mut self.held, audio);
        let mut audio = said.clone();
        audio::gain(&mut audio, &self.settings.gain);
        let transcript = if self.settings.engine == Engine::Openrouter {
            let result = core.engines
                .cloud
                .finalize_while(&audio, &self.settings, || {
                    if self.cancelled.load(Ordering::Acquire) {
                        Err("cancelled")
                    } else {
                        Ok(())
                    }
                });
            if result == Err("request_rejected") && said.len() < HELD_LIMIT {
                core.log("request_rejected", None);
                self.held = said;
                return Ok(());
            }
            result?
        } else {
            let transcript = core.engines.finalize_with_progress(
                &audio,
                &self.settings,
                Arc::clone(&self.cancelled),
                &mut |on| core.model_loading(&self.cancelled, "speech", on),
            )?;
            self.output.cpu_fallback |= transcript.cpu_fallback;
            transcript.text
        };
        if self.cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if !transcript.trim().is_empty() {
            send.send(transcript).map_err(|_| "cancelled")?;
        }
        Ok(())
    }

    fn write_transcript(&mut self, core: &Core, transcript: String, destination: &super::destination::Destination, profile: super::profile::Profile) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let continuation = self
            .output
            .text
            .chars()
            .next_back()
            .is_some_and(|c| !".!?…\n。！？".contains(c));
        let (text, _, failure) = core.edit_transcript(
            transcript,
            &self.settings,
            &self.variants,
            &self.cancelled,
            continuation,
        );
        self.output.notice = self.output.notice.or(failure);
        let cancelled = Arc::clone(&self.cancelled);
        if self.output.undelivered.is_some() {
            self.output.set_aside("", &text);
            return Ok(());
        }
        let text = self.output.apply_profile(text, profile, &self.settings);
        match self.deliver(core, &text, destination, &cancelled) {
            Err(code) if code != "cancelled" && !self.cancelled.load(Ordering::Acquire) => {
                self.output.set_aside(code, &text);
                core.log_undelivered(code);
                #[cfg(windows)]
                if let Some(reason) = destination.refusal() {
                    core.log(reason, None);
                }
                Ok(())
            }
            result => result,
        }
    }

    fn deliver(
        &mut self,
        core: &Core,
        text: &str,
        destination: &super::destination::Destination,
        cancelled: &AtomicBool,
    ) -> Result<()> {
        // A tooltip, a hung window or Alt+Tab there and back takes the front for a moment.
        let since = std::time::Instant::now();
        while self.target.is_some() && inject::foreground() != self.target {
            if cancelled.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            if since.elapsed() > FRONT_RETURNS {
                return Err("injection_focus_changed");
            }
            thread::sleep(Duration::from_millis(20));
        }
        // Each phrase is pasted whole (the clipboard comes back after): typing it as Unicode
        // key events garbles text in some editors, e.g. Windows 11 Notepad repeats one letter.
        let owner = core.clipboard_owner()?;
        #[cfg(windows)]
        if !text.is_empty() {
            if let Some(hint) = core.spelling_hint(destination, &self.settings, text, self.output.text.is_empty()) {
                let sep = separator(&self.output.text, text);
                let original = format!("{sep}{text}");
                let corrected = format!("{sep}{}", hint.text);
                let applied = destination.paste(owner, &original, false, cancelled, Some(&corrected),
                    || core.hint_valid(destination, &self.settings, &hint))?;
                if applied {
                    if hint.draft.is_none() {
                        destination.corrected.store(true, Ordering::Release);
                        if self.output.before_profile.is_none() {
                            self.output.before_profile = Some(format!("{}{original}", self.output.text));
                        }
                    }
                    self.output.text.push_str(&corrected);
                } else {
                    self.output.text.push_str(&original);
                }
                return Ok(());
            }
        }
        self.append(text, |chunk| {
            destination.paste(owner, chunk, false, cancelled,
                #[cfg(windows)] None,
                #[cfg(windows)] || true).map(|_| ())
        })
    }

    fn append(&mut self, text: &str, write: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if !text.is_empty() {
            let chunk = format!("{}{text}", separator(&self.output.text, text));
            write(&chunk)?;
            self.output.text.push_str(&chunk);
        }
        Ok(())
    }
}

fn join_held(held: &mut Vec<f32>, audio: Vec<f32>) -> Vec<f32> {
    let mut said = std::mem::take(held);
    said.extend(audio);
    said
}

/// Settings for the live draft: the same recognition; AI cleanup per phrase only in the cloud.
pub fn draft_settings(mut settings: Settings) -> Settings {
    if settings.ai_cleanup.local_model.is_some() {
        settings.ai_cleanup.enabled = false;
    }
    settings
}

pub(super) fn quiet_boundary(samples: &[f32]) -> usize {
    let n = samples.len() / FRAME_SIZE;
    let start = n.saturating_sub(25);
    let frame = samples
        .chunks_exact(FRAME_SIZE)
        .enumerate()
        .skip(start)
        .min_by(|(_, a), (_, b)| {
            let energy = |buf: &[f32]| buf.iter().map(|x| x * x).sum::<f32>();
            energy(a).total_cmp(&energy(b))
        })
        .map_or(n, |(i, _)| i + 1);
    frame * FRAME_SIZE
}

pub(super) fn separator(previous: &str, next: &str) -> &'static str {
    let joined_left = previous
        .chars()
        .next_back()
        .is_none_or(|ch| ch.is_whitespace() || "([{".contains(ch));
    let joined_right = next.starts_with([',', '.', ';', ':', '!', '?', ')', ']', '}']);
    if joined_left || joined_right {
        ""
    } else {
        " "
    }
}
