//! Dictation into the Translate window, like on translate.aerra.io: every phrase that ends in a pause goes into the
//! field at once, and the open phrase is recognised again now and then and shown as a draft until it ends.
//! The phrases are longer than those of live typing: a short pause inside a sentence does not cut it.
use super::{
    core::Core,
    live_typing::{quiet_boundary, separator},
    shell,
};
use crate::{
    audio,
    settings::{Engine, Settings},
};
use earshot::{Detector, FRAME_SIZE};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Weak,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;

const fn frames(ms: usize) -> usize {
    (audio::SAMPLE_RATE as usize * ms / 1000).div_ceil(FRAME_SIZE)
}
/// A pause this long ends a phrase, as on the site.
const PAUSE: usize = frames(600);
/// From this length on a breath is enough, and at the hard limit the quietest place nearby. Parakeet with dictionary
/// words takes about 0.15 s for a second of speech (RTX 4050), so a longer phrase would keep the user waiting.
const LONG: usize = frames(10_000);
const HARD: usize = frames(20_000);
const BREATH: usize = frames(250);
const MIN_VOICE: usize = 4;
/// Kept from before the speech, so the first syllable is whole.
const BEFORE: usize = frames(200);
const DRAFT_FROM: usize = frames(700) * FRAME_SIZE;
const DRAFT_EVERY: usize = frames(1200) * FRAME_SIZE;
/// A draft delays the phrase after it. One that takes longer is the last of its phrase, and when the phrase was
/// short, this computer shows only finished phrases.
const DRAFT_COST: Duration = Duration::from_millis(1500);
const SHORT: usize = frames(5000) * FRAME_SIZE;
const CHUNK: usize = FRAME_SIZE * 48;
/// A provider can refuse a short phrase: up to this length it goes again with the next one.
const HELD: usize = audio::SAMPLE_RATE as usize * 4;

#[derive(Default)]
struct Cutter {
    detector: Detector,
    /// The open phrase, or the moment before the next one.
    audio: Vec<f32>,
    processed: usize,
    voiced: usize,
    quiet: usize,
}

impl Cutter {
    fn next(&mut self) -> Option<Vec<f32>> {
        while self.audio.len() >= self.processed + FRAME_SIZE {
            let end = self.processed + FRAME_SIZE;
            let voice = self.detector.predict(&self.audio[self.processed..end]).is_voice();
            self.processed = end;
            if let Some(phrase) = self.hear(voice) {
                return Some(phrase);
            }
        }
        None
    }

    fn hear(&mut self, voice: bool) -> Option<Vec<f32>> {
        if voice {
            self.voiced += 1;
            self.quiet = 0;
        } else {
            self.quiet += 1;
        }
        if self.voiced == 0 {
            let extra = self.processed.saturating_sub(BEFORE * FRAME_SIZE);
            self.audio.drain(..extra);
            self.processed -= extra;
            return None;
        }
        let length = self.processed / FRAME_SIZE;
        if length < HARD && self.quiet < if length < LONG { PAUSE } else { BREATH } {
            return None;
        }
        let cut = if self.quiet == 0 { quiet_boundary(&self.audio[..self.processed]) } else { self.processed };
        let enough = self.voiced >= MIN_VOICE;
        let phrase = self.audio.drain(..cut).collect();
        self.processed -= cut;
        self.voiced = self.processed / FRAME_SIZE;
        self.quiet = 0;
        enough.then_some(phrase)
    }

    /// The end of the recording ends the phrase too.
    fn rest(&mut self) -> Option<Vec<f32>> {
        let enough = self.voiced >= MIN_VOICE;
        let audio = std::mem::take(&mut self.audio);
        (self.processed, self.voiced, self.quiet) = (0, 0, 0);
        enough.then_some(audio)
    }

    fn speaking(&self) -> bool {
        self.voiced >= MIN_VOICE && self.quiet == 0
    }
}

#[derive(Default, Debug)]
pub struct Output {
    /// What is in the field already.
    pub text: String,
    /// The same before the AI cleanup.
    pub raw: Option<String>,
    pub cpu_fallback: bool,
    pub notice: Option<&'static str>,
    /// Not recognised yet: an error stopped the phrases, or they gave nothing. The normal way at the end of a
    /// dictation takes it, with its messages, and what was said is not lost.
    pub left: Option<Vec<f32>>,
}

#[derive(Default)]
struct Phrase {
    raw: String,
    text: String,
    cpu_fallback: bool,
    notice: Option<&'static str>,
}

/// `chunk`: new samples from an offset. `draft`: the text of an open phrase and its time, None while a model was loading.
/// `phrase`: puts a finished phrase into the field after the text so far.
fn listen(
    cancelled: &AtomicBool,
    tail: &mpsc::Receiver<Vec<f32>>,
    chunk: impl Fn(usize) -> Vec<f32>,
    mut draft: Option<impl FnMut(&[f32]) -> Result<Option<Duration>>>,
    mut phrase: impl FnMut(&[f32], &str) -> Result<Phrase>,
) -> Result<Output> {
    let mut out = Output::default();
    let mut cutter = Cutter::default();
    let mut held = Vec::new();
    let (mut offset, mut drafted, mut every) = (0, 0usize, DRAFT_EVERY);
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let whole = match tail.recv_timeout(Duration::from_millis(16)) {
            Ok(audio) => Some(audio),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("cancelled"),
        };
        let new = match &whole {
            Some(audio) => audio.get(offset..).unwrap_or_default().to_vec(),
            None => chunk(offset),
        };
        offset += new.len();
        cutter.audio.extend_from_slice(&new);
        loop {
            let ended = cutter.next();
            let last = ended.is_none();
            let Some(audio) = ended.or_else(|| whole.as_ref().and_then(|_| cutter.rest())) else { break };
            let mut said = std::mem::take(&mut held);
            said.extend(audio);
            drafted = 0;
            match phrase(&said, &out.text) {
                Ok(heard) => {
                    out.cpu_fallback |= heard.cpu_fallback;
                    out.notice = out.notice.or(heard.notice);
                    if !heard.text.trim().is_empty() {
                        let raw = out.raw.get_or_insert_default();
                        raw.push_str(separator(raw, &heard.raw));
                        raw.push_str(&heard.raw);
                        out.text.push_str(separator(&out.text, &heard.text));
                        out.text.push_str(&heard.text);
                    }
                }
                Err("cancelled") => return Err("cancelled"),
                Err("request_rejected") if said.len() < HELD => held = said,
                Err(_) => {
                    said.append(&mut cutter.audio);
                    if whole.is_none() {
                        said.extend_from_slice(end(cancelled, tail)?.get(offset..).unwrap_or_default());
                    }
                    out.left = Some(said);
                    return Ok(out);
                }
            }
            if last {
                break;
            }
        }
        if let Some(whole) = whole {
            if !held.is_empty() {
                out.left = Some(held);
            } else if out.text.is_empty() {
                out.left = Some(whole);
            }
            return Ok(out);
        }
        // Behind the speaker (a model was loading): finished phrases first.
        let open = cutter.audio.len();
        if new.len() < CHUNK && cutter.speaking() && open >= DRAFT_FROM && open >= drafted.saturating_add(every) {
            if let Some(show) = &mut draft {
                drafted = open;
                match show(&cutter.audio) {
                    Ok(Some(cost)) if cost > DRAFT_COST && open < SHORT => draft = None,
                    Ok(Some(cost)) if cost > DRAFT_COST => drafted = usize::MAX - HARD * FRAME_SIZE,
                    Ok(Some(cost)) => {
                        every = DRAFT_EVERY.max(cost.as_millis() as usize * 3 * audio::SAMPLE_RATE as usize / 1000);
                    }
                    Ok(None) => {}
                    Err("cancelled") => return Err("cancelled"),
                    Err(_) => draft = None,
                }
            }
        }
    }
}

fn end(cancelled: &AtomicBool, tail: &mpsc::Receiver<Vec<f32>>) -> Result<Vec<f32>> {
    loop {
        match tail.recv_timeout(Duration::from_millis(50)) {
            Ok(audio) => return Ok(audio),
            Err(mpsc::RecvTimeoutError::Timeout) if !cancelled.load(Ordering::Acquire) => {}
            Err(_) => return Err("cancelled"),
        }
    }
}

pub struct QuickTyping {
    final_audio: mpsc::Sender<Vec<f32>>,
    worker: JoinHandle<Result<Output>>,
}

impl QuickTyping {
    pub fn start(
        core: Weak<Core>,
        settings: Settings,
        variants: BTreeMap<String, Vec<String>>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        let (final_audio, tail) = mpsc::channel();
        let worker = thread::spawn(move || {
            let app = || core.upgrade().ok_or("cancelled");
            // A cancelled local request ends the worker with its loaded model, and the next dictation would wait for it
            // again. A piece takes a second or two: it is finished and thrown away instead.
            let stop = if settings.engine == Engine::Local { Arc::default() } else { Arc::clone(&cancelled) };
            let recognize = |audio: &[f32]| {
                let core = app()?;
                let mut audio = audio.to_vec();
                audio::gain(&mut audio, &settings.gain);
                let mut loaded = false;
                let started = Instant::now();
                let heard = core.engines.finalize_with_progress(&audio, &settings, Arc::clone(&stop), &mut |on| {
                    loaded = true;
                    core.model_loading(&cancelled, "speech", on);
                })?;
                if cancelled.load(Ordering::Acquire) {
                    return Err("cancelled");
                }
                Ok((heard, (!loaded).then(|| started.elapsed())))
            };
            // A draft costs nothing on this computer. In the cloud each one would be a paid request.
            let draft = (settings.engine == Engine::Local).then_some(|audio: &[f32]| {
                let (heard, cost) = recognize(audio)?;
                shell::private_event(&app()?.app, "quick", "quick_draft", json!({ "text": heard.text.trim() }));
                Ok(cost)
            });
            let phrase = |audio: &[f32], before: &str| {
                let (heard, _) = recognize(audio)?;
                let core = app()?;
                let mut said = Phrase { raw: heard.text.trim().to_owned(), cpu_fallback: heard.cpu_fallback, ..Default::default() };
                if !said.raw.is_empty() {
                    let open = before.chars().next_back().is_some_and(|c| !".!?…\n。！？".contains(c));
                    let (text, _, failure) = core.edit_transcript(said.raw.clone(), &settings, &variants, &cancelled, open);
                    if cancelled.load(Ordering::Acquire) {
                        return Err("cancelled");
                    }
                    (said.text, said.notice) = (text, failure);
                }
                // An empty phrase takes its draft away.
                shell::private_event(&core.app, "quick", "quick_dictation", json!({ "text": said.text }));
                Ok(said)
            };
            let chunk = |offset| core.upgrade().map(|core| core.audio.recording_chunk(offset, CHUNK)).unwrap_or_default();
            listen(&cancelled, &tail, chunk, draft, phrase)
        });
        Self { final_audio, worker }
    }

    pub fn finish(self, audio: Vec<f32>) -> Result<Output> {
        let _ = self.final_audio.send(audio);
        self.worker.join().map_err(|_| "recognition_failed")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type Draft = fn(&[f32]) -> Result<Option<Duration>>;

    fn cutter(pattern: &[(bool, usize)]) -> Vec<usize> {
        let mut cutter = Cutter::default();
        let mut cuts = Vec::new();
        for &(voice, frames) in pattern {
            for _ in 0..frames {
                cutter.audio.extend([if voice { 0.3 } else { 0.0 }; FRAME_SIZE]);
                cutter.processed += FRAME_SIZE;
                cuts.extend(cutter.hear(voice).map(|phrase| phrase.len() / FRAME_SIZE));
            }
        }
        cuts.extend(cutter.rest().map(|phrase| phrase.len() / FRAME_SIZE));
        cuts
    }

    #[test]
    fn a_phrase_ends_at_a_real_pause_only() {
        // Short pauses inside a sentence stay inside, silence before it is dropped but for a moment.
        assert_eq!(cutter(&[(false, 200), (true, 50), (false, PAUSE - 1), (true, 30), (false, PAUSE), (true, 20)]),
            [BEFORE + 50 + PAUSE - 1 + 30 + PAUSE, 20]);
        assert_eq!(cutter(&[(true, MIN_VOICE - 1), (false, PAUSE)]), [0; 0]);
    }

    #[test]
    fn a_long_phrase_is_cut_at_a_breath_and_never_grows_without_end() {
        assert_eq!(cutter(&[(true, LONG), (false, BREATH), (true, 10)]), [LONG + BREATH, 10]);
        let cuts = cutter(&[(true, HARD * 2)]);
        assert!(cuts[0] <= HARD && cuts[0] >= HARD - 25);
        assert_eq!(cuts.iter().sum::<usize>(), HARD * 2, "no sample is lost");
    }

    /// Speech stands for itself: the text of a phrase is its length in seconds, rounded.
    fn dictate(audio: &[f32], draft: Option<Draft>, fail_at: Option<usize>) -> (Result<Output>, Vec<usize>) {
        let (send, tail) = mpsc::channel();
        let sent = RefCell::new(Some(send));
        let heard = RefCell::new(Vec::new());
        let out = listen(&AtomicBool::new(false), &tail,
            |offset| {
                let new = audio.get(offset..audio.len().min(offset + CHUNK / 2)).unwrap_or_default().to_vec();
                if new.is_empty() {
                    if let Some(send) = sent.borrow().as_ref() { let _ = send.send(audio.to_vec()); }
                }
                new
            },
            draft,
            |said, before| {
                heard.borrow_mut().push(said.len());
                if fail_at == Some(heard.borrow().len()) {
                    if let Some(send) = sent.borrow().as_ref() { let _ = send.send(audio.to_vec()); }
                    return Err("network_error");
                }
                let text = if before.is_empty() { "One." } else { "Two." };
                Ok(Phrase { raw: text.to_lowercase(), text: text.into(), ..Default::default() })
            });
        (out, heard.into_inner())
    }

    fn speech() -> Vec<f32> {
        // Two spoken sentences with 1.2 s of silence between them.
        let data = std::fs::read(std::env::var_os("AERRA_TWO_PHRASES_PCM").unwrap()).unwrap();
        data.chunks_exact(4).map(|x| f32::from_le_bytes(x.try_into().unwrap())).collect()
    }

    #[test]
    fn silence_and_a_failed_phrase_leave_the_audio_to_the_normal_way() {
        let quiet = vec![0.0; CHUNK * 3];
        let (out, heard) = dictate(&quiet, None, None);
        assert_eq!(out.unwrap().left.unwrap().len(), quiet.len());
        assert!(heard.is_empty());
    }

    #[test]
    #[ignore = "requires AERRA_TWO_PHRASES_PCM, 16 kHz mono f32"]
    fn phrases_arrive_while_speaking_and_errors_lose_nothing() {
        let audio = speech();
        let (out, heard) = dictate(&audio, None, None);
        let out = out.unwrap();
        assert_eq!((out.text.as_str(), out.raw.as_deref()), ("One. Two.", Some("one. two.")));
        assert!(out.left.is_none() && heard.len() == 2, "{heard:?}");
        let (out, heard) = dictate(&audio, None, Some(2));
        let out = out.unwrap();
        assert_eq!(out.text, "One.");
        assert!(out.left.unwrap().len() >= heard[1]);
        // A slow computer stops after its first draft.
        static DRAFTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn slow(_: &[f32]) -> Result<Option<Duration>> { DRAFTS.fetch_add(1, Ordering::Relaxed); Ok(Some(DRAFT_COST * 2)) }
        fn fast(_: &[f32]) -> Result<Option<Duration>> { DRAFTS.fetch_add(1, Ordering::Relaxed); Ok(Some(Duration::from_millis(200))) }
        dictate(&audio, Some(slow), None).0.unwrap();
        assert_eq!(DRAFTS.swap(0, Ordering::Relaxed), 1);
        dictate(&audio, Some(fast), None).0.unwrap();
        assert!(DRAFTS.load(Ordering::Relaxed) > 1);
    }
}
