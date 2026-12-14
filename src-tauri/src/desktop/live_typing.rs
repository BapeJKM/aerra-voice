#[cfg(test)]
mod tests {
    use super::*;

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
    settings::{Engine, OutputMode, Settings},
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

#[derive(Default)]
struct Endpoint {
    frames: usize,
    voice: usize,
    quiet: usize,
    min_frames: usize,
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
        (self.quiet >= if self.editing { 9 } else { PAUSE_FRAMES }
            && self.frames >= self.min_frames)
            || (self.quiet >= if self.editing { 3 } else { 1 } && self.frames >= MAX_SEGMENT_FRAMES)
            || self.frames >= HARD_LIMIT_FRAMES
    }
}

#[derive(Default)]
pub struct Output {
    pub text: String,
    pub cpu_fallback: bool,
}

type Result<T> = std::result::Result<T, &'static str>;

pub struct LiveTyping {
    final_audio: mpsc::Sender<Vec<f32>>,
    worker: JoinHandle<Result<Output>>,
}

impl LiveTyping {
    pub fn start(
        core: Weak<Core>,
        generation: u64,
        target: Option<usize>,
        settings: Settings,
        variants: BTreeMap<String, Vec<String>>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        let (final_audio, tail) = mpsc::channel::<Vec<f32>>();
        // A cloud editor is fast enough to edit each phrase as it is spoken, with the text
        // already written as context. The local editor is slower than speech: per phrase it
        // queued the phrases, so the text only appeared after the user stopped. With it the raw
        // recognition is typed (plus dictionary, snippets, mechanical cleanup). Either way one
        // AI edit of the whole text runs at the end and replaces the draft (Core::stop).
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
                    if let Err(code) = writer.write_transcript(&app, text) {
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
    detector: Detector,
    endpoint: Endpoint,
    pending: Vec<f32>,
    processed: usize,
    warned: bool,
}

impl Typing {
    fn new(
        settings: Settings,
        variants: BTreeMap<String, Vec<String>>,
        cancelled: Arc<AtomicBool>,
        target: Option<usize>,
    ) -> Self {
        let endpoint = Endpoint::for_settings(&settings);
        Self {
            settings,
            variants,
            cancelled,
            target,
            output: Output::default(),
            detector: Detector::default(),
            endpoint,
            pending: Vec::new(),
            processed: 0,
            warned: false,
        }
    }

    fn feed(
        &mut self,
        samples: &[f32],
        mut emit: impl FnMut(&mut Self, Vec<f32>) -> Result<()>,
    ) -> Result<()> {
        self.pending.extend_from_slice(samples);
        while self.pending.len() >= self.processed + FRAME_SIZE {
            if self.cancelled.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            let end = self.processed + FRAME_SIZE;
            let voice = self
                .detector
                .predict(&self.pending[self.processed..end])
                .is_voice();
            self.processed = end;
            if self.endpoint.push(voice) {
                // In uninterrupted speech split at the quietest nearby frame. Reprocess the
                // retained suffix as part of the next phrase without feeding the detector twice.
                let cut = if self.endpoint.frames >= HARD_LIMIT_FRAMES && self.endpoint.quiet == 0 {
                    quiet_boundary(&self.pending[..end])
                } else {
                    end
                };
                let audio = self.pending.drain(..cut).collect();
                let endpoint =
                    std::mem::replace(&mut self.endpoint, Endpoint::for_settings(&self.settings));
                self.processed = end - cut;
                self.endpoint.frames = self.processed / FRAME_SIZE;
                self.endpoint.voice = self.endpoint.frames;
                if endpoint.voice >= MIN_VOICE_FRAMES {
                    emit(self, audio)?;
                }
            } else if self.endpoint.voice == 0 && end > FRAME_SIZE * PRE_CONTEXT_FRAMES {
                let drop = end - FRAME_SIZE * PRE_CONTEXT_FRAMES;
                self.pending.drain(..drop);
                self.processed -= drop;
            }
        }
        Ok(())
    }

    fn flush(&mut self, emit: impl FnOnce(&mut Self, Vec<f32>) -> Result<()>) -> Result<()> {
        let audio = std::mem::take(&mut self.pending);
        if self.cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let tail = &audio[self.processed..];
        if !tail.is_empty() {
            let mut last = [0.0; FRAME_SIZE];
            last[..tail.len()].copy_from_slice(tail);
            self.endpoint.push(self.detector.predict(last).is_voice());
        }
        if self.endpoint.voice >= MIN_VOICE_FRAMES {
            self.endpoint = Endpoint::for_settings(&self.settings);
            self.processed = 0;
            emit(self, audio)?;
        }
        Ok(())
    }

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
                    return self.flush(emit);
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
        mut audio: Vec<f32>,
        send: &mpsc::SyncSender<String>,
    ) -> Result<()> {
        if self.target.is_none() || inject::foreground() != self.target {
            return Err("injection_focus_changed");
        }
        audio::gain(&mut audio, &self.settings.gain);
        let transcript = if self.settings.engine == Engine::Openrouter {
            core.engines
                .cloud
                .finalize_while(&audio, &self.settings, || {
                    if self.cancelled.load(Ordering::Acquire) {
                        Err("cancelled")
                    } else if inject::foreground() != self.target {
                        Err("injection_focus_changed")
                    } else {
                        Ok(())
                    }
                })?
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
        if inject::foreground() != self.target {
            return Err("injection_focus_changed");
        }
        if !transcript.trim().is_empty() {
            send.send(transcript).map_err(|_| "cancelled")?;
        }
        Ok(())
    }

    fn write_transcript(&mut self, core: &Core, transcript: String) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if self.target.is_none() || inject::foreground() != self.target {
            return Err("injection_focus_changed");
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
            &self.output.text,
        );
        if let Some(code) = failure.filter(|_| !self.warned) {
            self.warned = true;
            core.notify("error", code);
        }
        let target = self.target;
        let cancelled = Arc::clone(&self.cancelled);
        // Each phrase is pasted whole (the clipboard comes back after): typing it as Unicode
        // key events garbles text in some editors, e.g. Windows 11 Notepad repeats one letter.
        let owner = core.clipboard_owner()?;
        self.append(&text, |chunk| {
            inject::inject(owner, target, chunk, OutputMode::Paste, false, &cancelled)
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

/// Settings for the live draft: the same recognition; AI cleanup per phrase only in the cloud.
pub fn draft_settings(mut settings: Settings) -> Settings {
    if settings.ai_cleanup.local_model.is_some() {
        settings.ai_cleanup.enabled = false;
    }
    settings
}

fn quiet_boundary(samples: &[f32]) -> usize {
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

fn separator(previous: &str, next: &str) -> &'static str {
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
