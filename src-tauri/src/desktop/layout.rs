//! Verified layout correction on word boundaries or after a typing pause.
use super::core::{Core, State};
use crate::inject;
mod cyrillic;
mod lexicon;
mod native_edit;
mod profiles;
pub(super) mod quick;
use profiles::profile;
use std::{
    cell::OnceCell,
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use windows::core::HSTRING;
use windows::Win32::{
    Globalization::{ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory},
    System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
    UI::Accessibility::*,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

static ON: AtomicBool = AtomicBool::new(false);
static SERIAL: AtomicUsize = AtomicUsize::new(0);
static SIGNAL: OnceLock<mpsc::SyncSender<()>> = OnceLock::new();
// One overwriteable slot. The worker never holds the lock during Windows or
// dictionary calls. Only lengths and identities are retained, never input text.
static LATEST: Mutex<Option<Check>> = Mutex::new(None);
// The Russian or Ukrainian keyboard last typed on.
static HOME: AtomicUsize = AtomicUsize::new(0);

pub(super) fn remember_keyboard(layout: HKL) {
    if profile(layout).is_some_and(|p| cyrillic::cyrillic(p.lang)) {
        HOME.store(layout as usize, Ordering::Release);
    }
}

#[derive(Clone, Copy)]
struct Check {
    id: usize,
    win: usize,
    focus: usize,
    typed: usize,
    space: bool,
    erase: bool,
    armed: bool,
    at: Instant,
}

/// A pause this long ends a run. People stop in the middle of a word to think or to erase a letter.
const RUN_PAUSE: Duration = Duration::from_secs(10);

impl Check {
    /// `typed` is how many characters before the caret were typed in this run. Backspace takes the
    /// last one away and keeps the rest.
    fn advance(self, previous: Option<Self>) -> Option<Self> {
        let prior = previous.filter(|p| {
            p.id.wrapping_add(1) == self.id
                && p.win == self.win
                && p.focus == self.focus
                && self.at.duration_since(p.at) < RUN_PAUSE
        });
        if self.erase {
            let typed = prior.map_or(0, |p| p.typed.saturating_sub(1));
            return Some(Self {
                typed,
                armed: false,
                ..self
            });
        }
        if self.space && prior.is_none_or(|p| p.space) {
            return None;
        }
        Some(Self {
            typed: (1 + prior.map_or(0, |p| p.typed)).min(CONTEXT as usize),
            armed: self.space || prior.is_some_and(|p| p.typed >= 2),
            ..self
        })
    }
}

pub fn cancel() {
    SERIAL.fetch_add(1, Ordering::AcqRel);
}

pub fn configure(enabled: bool) {
    ON.store(enabled, Ordering::Release);
    SERIAL.fetch_add(1, Ordering::AcqRel);
}

// A space or a pause after three keys arms a check. Backspace shortens the run. Shortcuts and navigation break it
// by advancing the serial without scheduling a new check.
pub fn input(space: bool, letter: bool, erase: bool) {
    if !ON.load(Ordering::Acquire) {
        return;
    }
    let id = SERIAL.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    if !space && !letter && !erase {
        return;
    }
    let Some(tx) = SIGNAL.get() else { return };
    let Some(win) = inject::foreground() else {
        return;
    };
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(0, &mut info) } == 0 || info.hwndFocus.is_null() {
        return;
    }
    let next = Check {
        id,
        win,
        focus: info.hwndFocus as usize,
        space,
        erase,
        typed: 0,
        armed: false,
        at: Instant::now(),
    };
    let Ok(mut slot) = LATEST.lock() else { return };
    *slot = next.advance(*slot);
    if slot.is_some_and(|check| check.armed) {
        let _ = tx.try_send(());
    }
}

fn next_check(rx: &mpsc::Receiver<()>) -> Option<Check> {
    rx.recv().ok()?;
    loop {
        let check = *LATEST.lock().ok()?;
        let Some(check) = check.filter(|c| c.armed) else {
            rx.recv().ok()?;
            continue;
        };
        let delay = Duration::from_millis(if check.space { 24 } else { 650 });
        if rx
            .recv_timeout(delay.saturating_sub(check.at.elapsed()))
            .is_err()
        {
            return Some(check);
        }
    }
}
pub fn init(core: &Arc<Core>) {
    let (tx, rx) = mpsc::sync_channel(1);
    if SIGNAL.set(tx).is_err() {
        return;
    }
    let weak = Arc::downgrade(core);
    thread::spawn(move || {
        let mut services = None;
        while let Some(check) = next_check(&rx) {
            let Some(core) = weak.upgrade() else { break };
            if !current(&core, check.id, check.win) {
                continue;
            }
            if services.is_none() {
                services = Services::open()
            }
            if let Some(s) = &mut services {
                s.correct(&core, check);
            }
        }
    });
}
fn current(core: &Core, id: usize, win: usize) -> bool {
    SERIAL.load(Ordering::Acquire) == id
        && ON.load(Ordering::Acquire)
        && inject::foreground() == Some(win)
        && !core.paused()
        && core.state() == State::Idle
        && inject::wait_for_modifiers_released(Duration::from_millis(1))
}

/// The program that owns a window, for the log. No title and no text.
pub(super) fn window_program(window: usize) -> Option<String> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window as _, &mut pid) };
    executable(pid)
}

pub(super) fn executable(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        Some(
            String::from_utf16_lossy(&buf[..len as usize])
                .rsplit('\\')
                .next()?
                .to_lowercase(),
        )
    }
}

fn convert(word: &str, from: HKL, to: HKL) -> Option<String> {
    remap(word, from, to).filter(|s| s.chars().all(char::is_alphabetic))
}
fn remap(word: &str, from: HKL, to: HKL) -> Option<String> {
    word.chars()
        .map(|ch| unsafe {
            let key = VkKeyScanExW(u16::try_from(ch as u32).ok()?, from);
            if !(0..=511).contains(&key) {
                return None;
            }
            let scan = MapVirtualKeyExW((key & 255) as u32, MAPVK_VK_TO_VSC, from);
            let vk = MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK, to);
            if scan == 0 || vk == 0 {
                return None;
            }
            let mut state = [0; 256];
            if key & 256 != 0 {
                state[VK_SHIFT as usize] = 128
            }
            let mut buf = [0u16; 4];
            // Bit 2 keeps the active keyboard's dead-key state intact.
            if ToUnicodeEx(vk, scan, state.as_ptr(), buf.as_mut_ptr(), 4, 4, to) != 1 {
                return None;
            }
            char::from_u32(buf[0] as u32)
        })
        .collect()
}

const CONTEXT: i32 = 64;
const MAX_WORDS: usize = 4;

fn plain(word: &str) -> bool {
    (1..=24).contains(&word.chars().count())
        && word.chars().all(char::is_alphabetic)
        && (word.chars().skip(1).all(char::is_lowercase)
            || (word.chars().count() > 3 && word.chars().all(char::is_uppercase)))
}

// On US keyboards Cyrillic letters such as х, ж, б and ю share punctuation
// keys. They must map back to letters in the candidate layout.
fn punctuation_keys(word: &str) -> bool {
    (2..=24).contains(&word.len())
        && !(word.contains('[') && word.contains(']'))
        && !word.trim_end_matches('.').contains('.')
        && !(word.len() < 4 && word.ends_with(['.', ',', ';']))
        && word.bytes().any(|b| b.is_ascii_lowercase())
        && word.bytes().any(|b| b.is_ascii_punctuation())
        && word.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_lowercase() || (i == 0 && b.is_ascii_uppercase()) || b"[];',.`".contains(&b)
        })
}

// Never rewrite a partial word at the left edge of the UI Automation range.
fn suffix(context: &str, space: bool) -> Option<&str> {
    let body = if space {
        context.strip_suffix(' ')?
    } else {
        context
    };
    let body = if context.encode_utf16().count() >= CONTEXT as usize {
        body.split_once(char::is_whitespace)?.1
    } else {
        body
    };
    Some(body.rsplit(['\n', '\r', '\t']).next()?)
}

// If a run began in the middle of an old word, skip that word entirely.
fn recent_text(context: &str, typed: usize) -> Option<&str> {
    match context.char_indices().rev().nth(typed) {
        None => Some(context),
        Some((index, c)) => {
            let recent = &context[index + c.len_utf8()..];
            if c.is_whitespace() {
                Some(recent)
            } else {
                Some(recent.split_once(char::is_whitespace)?.1)
            }
        }
    }
}

/// One reading of the typed keys: what the word list of its language says about
/// it. The costly answers are computed on first use only.
struct Reading<'a> {
    lexicon: Option<&'static lexicon::Lexicon>,
    profile: profiles::Profile,
    text: &'a str,
    word: OnceCell<Option<f32>>,
    near: OnceCell<Option<f32>>,
}

impl<'a> Reading<'a> {
    fn new(
        lexicon: Option<&'static lexicon::Lexicon>,
        profile: profiles::Profile,
        text: &'a str,
    ) -> Self {
        Self {
            lexicon,
            profile,
            text,
            word: OnceCell::new(),
            near: OnceCell::new(),
        }
    }
    /// Zipf frequency (log10 per billion words) when it is a known word.
    fn word(&self) -> Option<f32> {
        *self.word.get_or_init(|| self.lexicon?.zipf(self.text))
    }
    /// The most frequent known word one typo away.
    fn near(&self) -> Option<f32> {
        *self.near.get_or_init(|| self.lexicon?.near(self.text))
    }
    /// Whether a longer known word starts with it.
    fn extends(&self) -> bool {
        self.lexicon.is_some_and(|l| l.extends(self.text))
    }
    /// Whether a known word starts with all but the last `cut` letters.
    fn stem(&self, cut: usize) -> bool {
        let keep = self.text.chars().count().saturating_sub(cut);
        let end = self
            .text
            .char_indices()
            .nth(keep)
            .map_or(self.text.len(), |(i, _)| i);
        let stem = &self.text[..end];
        self.lexicon
            .is_some_and(|l| l.zipf(stem).is_some() || l.extends(stem))
    }
    fn score(&self) -> f32 {
        self.profile.score(self.text)
    }
}

#[derive(Clone, Copy)]
struct Situation {
    len: usize,
    /// A Space ended the word. Otherwise he paused and may still be typing it.
    space: bool,
    /// Judged as part of a longer edit, where another word carries the evidence.
    follows: bool,
    /// Nothing before the word on the line, or a word of the target language.
    opening: bool,
}

// The decision rule, see docs/layout-fixer.md. Zipf values: 7 is "the", 3 a word
// seen once in a million, 1 the rarest kept.
/// A word that is common at the start of a message, or next to an edit, beats a
/// rare typed word (one outside the 50,000 most common).
const OPENING_WORD: f32 = 5.7;
const RARE: f32 = 2.5;
/// How much more common the edit must be than the word the keys may be a typo of.
const TYPO_GAP: f32 = 1.0;
/// The least frequency of an edit, by length: short strings are words by chance.
const FLOOR: f32 = 1.5;
const FLOOR_THREE: f32 = 3.5;
const FLOOR_PAUSE: f32 = 2.5;
/// A long reading one typo away from a word this common counts, a little less.
const NEAR_WORD: f32 = 3.0;
const NEAR_COST: f32 = 1.5;
/// A short Russian/Ukrainian edit needs this frequency (8 per million) or foreign-looking keys.
const PAIR_SHORT: f32 = 3.9;

#[derive(Clone, Copy, Debug)]
struct Verdict {
    /// Higher is more certain: the Zipf frequency of the edit, less for weaker evidence.
    rank: f32,
    /// The typed keys are a known word of their own language, already weighed against
    /// the edit. The Windows spelling veto does not apply to this word.
    weighed: bool,
    /// The edit is a known word, not a typo or a form of one.
    exact: bool,
}

/// Whether `typed` should become `meant`: Some(verdict) or None.
///
/// An edit needs positive evidence: `meant` must be a known word, or, for a long
/// word ended by Space, a typo of a common word or a form of a known stem. The
/// typed keys must be implausible in their own language: not a known word, and not
/// a typo of a word nearly as common as the edit. A pause asks for more: the keys
/// must not be the start of a longer typed-language word, and `meant` must be a
/// known word. Character statistics only veto.
fn fixable(s: Situation, typed: &Reading, meant: &Reading) -> Option<Verdict> {
    let gain = meant.score() - typed.score();
    let short = match s.len {
        1 => 5.0,
        2 => 4.5,
        3 => FLOOR_THREE,
        _ => FLOOR,
    };
    if let Some(own) = typed.word() {
        // Weighed by frequency alone: character statistics say little about short words.
        // Inside a longer edit a short typed word only has to be clearly rarer.
        let common = meant.word().filter(|&z| {
            (s.follows && s.len <= 3 && z >= short && z >= own + TYPO_GAP)
                || (own < RARE
                    && s.len <= 5
                    && ((s.follows && z >= 4.5) || (s.opening && s.len >= 3 && z >= OPENING_WORD)))
        });
        return common.map(|rank| Verdict {
            rank,
            weighed: true,
            exact: true,
        });
    }
    let long = s.space && s.len >= 6 && gain >= s.len as f32;
    let zipf = match meant.word() {
        Some(z) => z,
        None if long && meant.near().is_some_and(|z| z >= NEAR_WORD) => meant.near()? - NEAR_COST,
        // A rare form: a known word starts with all but its last two letters.
        None if long && s.len >= 8 && typed.near().is_none() && meant.stem(2) => {
            return Some(Verdict {
                rank: 1.0,
                weighed: false,
                exact: false,
            });
        }
        None => return None,
    };
    let floor = match s.len {
        1 | 2 if s.follows => short,
        2 if s.opening && gain >= 0.0 => OPENING_WORD,
        1 | 2 => return None,
        _ => short,
    };
    if zipf < floor || gain < 0.0 {
        return None;
    }
    if s.len >= 4 && typed.near().is_some_and(|z| zipf - z < TYPO_GAP) {
        return None;
    }
    if !s.space {
        let three = s.len > 3 || (s.opening && zipf >= OPENING_WORD);
        if s.len < 3 || !three || zipf < FLOOR_PAUSE || meant.word().is_none() || typed.extends() {
            return None;
        }
    }
    Some(Verdict {
        rank: zipf,
        weighed: false,
        exact: meant.word().is_some(),
    })
}

fn neutral_or_target_context(context: &str, word: &str, from: HKL, to: HKL) -> bool {
    let Some(prefix) = context.trim_end_matches(' ').strip_suffix(word) else {
        return false;
    };
    let line = prefix.rsplit(['\n', '\r']).next().unwrap_or("").trim_end();
    let Some(previous) = line.split_whitespace().next_back() else {
        return true;
    };
    let previous = previous.trim_matches(|c: char| !c.is_alphabetic());
    if previous.is_empty() {
        return false;
    }
    if convert(previous, from, from).is_none() && convert(previous, to, to).is_some() {
        return true;
    }
    // A word typed on the wrong keyboard as well, as "фку" in "рщц фку нщг".
    let lexicon = |layout| lexicon::lexicon(profile(layout)?.lang);
    lexicon(from).is_some_and(|l| l.zipf(previous).is_none())
        && convert(previous, from, to)
            .zip(lexicon(to))
            .is_some_and(|(meant, l)| l.zipf(&meant).is_some_and(|z| z >= FLOOR_THREE))
}

// Evidence from the last few words on this line. Never expand an edit
// into the context, or carry a preference across fields or lines.
fn context_bias(
    context: &str,
    word: &str,
    source: profiles::Profile,
    target: profiles::Profile,
) -> f32 {
    let Some(prefix) = context.trim_end_matches(' ').strip_suffix(word) else {
        return 0.0;
    };
    let mut votes = 0.0f32;
    for prior in prefix
        .rsplit(['\n', '\r'])
        .next()
        .unwrap_or("")
        .split_whitespace()
        .rev()
        .take(3)
    {
        let token = prior.trim_matches(|c: char| !c.is_alphabetic());
        if !plain(token) {
            break;
        }
        let (a, b) = (source.observation(token), target.observation(token));
        let delta = match (a, b) {
            (Some(_), None) => -1.0,
            (None, Some(_)) => 1.0,
            (Some(x), Some(y)) => ((y as f32).ln_1p() - (x as f32).ln_1p()).clamp(-1.0, 1.0),
            (None, None) => ((target.score(token) - source.score(token)) / 16.0).clamp(-1.0, 1.0),
        };
        votes += delta;
    }
    votes.clamp(-1.5, 1.5)
}

/// Russian or Ukrainian, and how much that counts in Zipf units: the words before
/// the edit count most, then the Cyrillic keyboard last typed on.
fn cyrillic_preference(context: &str, word: &str) -> Option<(&'static str, f32)> {
    let before = context.trim_end_matches(' ').strip_suffix(word)?;
    let (ru, uk) = (profiles::lookup("ru")?, profiles::lookup("uk")?);
    let lean = cyrillic::lean(before, ru, uk);
    if lean != 0.0 {
        return Some((if lean > 0.0 { "uk" } else { "ru" }, 3.0));
    }
    match HOME.load(Ordering::Acquire) {
        0 => None,
        home => Some(profile(home as HKL)?.lang)
            .filter(|l| cyrillic::cyrillic(l))
            .map(|l| (l, 1.0)),
    }
}

/// What the words before the first changed word of an edit say about the
/// language, see `cyrillic::lean`. `edit` is about to replace the end of `context`.
fn lean_before(
    context: &str,
    edit: &str,
    source: profiles::Profile,
    target: profiles::Profile,
) -> f32 {
    let kept = context.chars().count().saturating_sub(edit.chars().count());
    let old = context.chars().skip(kept);
    let same = old.zip(edit.chars()).take_while(|(a, b)| a == b).count();
    let before: String = context.chars().take(kept + same).collect();
    cyrillic::lean(
        before.trim_end_matches(|c: char| !c.is_whitespace()),
        source,
        target,
    )
}

struct Correction {
    layout: HKL,
    lang: &'static str,
    text: String,
}

struct AwaitSpace {
    prefix: String,
    anchor: IUIAutomationTextRange,
}

enum Inspection {
    Pending(AwaitSpace),
    Ready(Correction),
}

struct Services {
    ui: IUIAutomation,
    factory: Option<ISpellCheckerFactory>,
    checkers: HashMap<String, Option<ISpellChecker>>,
}
impl Services {
    fn open() -> Option<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            Some(Self {
                ui: CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).ok()?,
                factory: CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_ALL).ok(),
                checkers: HashMap::new(),
            })
        }
    }
    // A positive source spelling check can veto an edit. It never nominates
    // a target or supplies replacement text. Missing packs are optional.
    fn protected(&mut self, layout: HKL, word: &str) -> bool {
        self.spelled(layout, word) == Some(true)
    }
    // None when Windows has no spelling pack for the layout's language.
    fn spelled(&mut self, layout: HKL, word: &str) -> Option<bool> {
        let factory = self.factory.as_ref()?;
        let locale = profiles::locale(layout)?;
        let checker = self
            .checkers
            .entry(locale)
            .or_insert_with_key(|locale| unsafe {
                factory
                    .CreateSpellChecker(&HSTRING::from(locale.as_str()))
                    .ok()
            })
            .as_ref()?;
        unsafe {
            let errors = checker.Check(&HSTRING::from(word.to_lowercase())).ok()?;
            let mut first = None;
            Some(errors.Next(&mut first).0 == 1 && first.is_none())
        }
    }
    // Whether a word belongs to the language of an installed layout.
    fn known(&mut self, layout: HKL, lang: profiles::Profile, word: &str) -> Option<bool> {
        let spelled = self.spelled(layout, word);
        cyrillic::verdict(spelled, lang.attested(word), word.chars().count())
    }

    fn candidate(&mut self, context: &str, from: HKL, space: bool) -> Option<Correction> {
        self.candidate_in(context, context, from, space)
    }
    fn candidate_in(
        &mut self,
        context: &str,
        recent: &str,
        from: HKL,
        space: bool,
    ) -> Option<Correction> {
        let source = profile(from)?;
        let body = suffix(recent, space)?;
        let words: Vec<_> = body
            .rsplit(' ')
            .take(MAX_WORDS)
            .take_while(|w| plain(w) || punctuation_keys(w))
            .collect();
        if words.is_empty() {
            return None;
        }
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(layouts.len() as i32, layouts.as_mut_ptr()) };
        let mut options = Vec::new();
        for &to in layouts.get(..n as usize)? {
            let Some(other) = profile(to) else { continue };
            if source.lang != other.lang {
                options.push((to, other));
            }
        }
        // Right to left. Every word of an edit needs evidence of its own, see `fixable`.
        // The edit grows left only while the words before it are wrong the same way.
        let mut best = None;
        let mut exempt = Vec::new();
        let typed_lexicon = lexicon::lexicon(source.lang);
        let mut alive = vec![true; options.len()];
        let mut ranks = vec![0.0f32; options.len()];
        let mut weighed = vec![Vec::new(); options.len()];
        let mut weak = vec![false; options.len()];
        let mut proven = vec![false; options.len()];
        let mut texts = vec![String::new(); options.len()];
        // Russian and Ukrainian readings of the same keys can both be words. Then the
        // words before them decide, else the Cyrillic keyboard last typed on.
        let preferred = cyrillic_preference(context, words[0]);
        for (i, &word) in words.iter().enumerate() {
            // A final stop or comma is commonly just punctuation.
            let stem = word.trim_end_matches(['.', ',', ';']);
            if stem != word && source.score(stem) >= 8.0 * stem.chars().count() as f32 {
                break;
            }
            // The word lists judge the keys without the punctuation: "flufy," is a typo too.
            let typed = Reading::new(typed_lexicon, source, stem);
            let mut first = None;
            for (j, &(layout, target)) in options.iter().enumerate() {
                if !alive[j] {
                    continue;
                }
                let mapped = convert(word, from, layout).filter(|m| m != word);
                let (verdict, strong) = match mapped.as_deref() {
                    None => (None, false),
                    // One word with the keys Russian and Ukrainian disagree on, see `cyrillic`.
                    Some(mapped) if cyrillic::pair(source.lang, target.lang) => {
                        let readers = [(source.lang, from, source), (target.lang, layout, target)];
                        let lean = lean_before(context, &format!("{mapped} "), source, target);
                        let allowed = i == 0
                            && space
                            && cyrillic::swap_allowed(
                                word,
                                mapped,
                                target.lang,
                                lean,
                                |lang, word| {
                                    let &(_, layout, profile) =
                                        readers.iter().find(|r| r.0 == lang)?;
                                    self.known(layout, profile, word)
                                },
                            );
                        let rank = lexicon::lexicon(target.lang)
                            .and_then(|l| l.zipf(mapped))
                            .unwrap_or(1.0);
                        // The Ukrainian sample is small: a short word it lacks may still be a
                        // word. Then only a common edit or keys that look foreign will do.
                        let len = word.chars().count();
                        let plausible =
                            len <= 5 && rank < PAIR_SHORT && source.score(word) >= 8.0 * len as f32;
                        // Character statistics veto here too, as in `fixable`.
                        let looks = target.score(mapped) >= source.score(word);
                        let verdict = (allowed && !plausible && looks).then_some(Verdict {
                            rank,
                            weighed: false,
                            exact: true,
                        });
                        (verdict, verdict.is_some())
                    }
                    Some(mapped) => {
                        let meant = Reading::new(lexicon::lexicon(target.lang), target, mapped);
                        let situation = Situation {
                            len: word.chars().count(),
                            space: space || i > 0,
                            follows: false,
                            opening: i == 0
                                && neutral_or_target_context(context, word, from, layout),
                        };
                        // A short word may ride on a neighbour with evidence of its own.
                        match fixable(situation, &typed, &meant) {
                            Some(verdict) => (Some(verdict), true),
                            None => (
                                fixable(
                                    Situation {
                                        follows: true,
                                        ..situation
                                    },
                                    &typed,
                                    &meant,
                                ),
                                false,
                            ),
                        }
                    }
                };
                let (Some(mapped), Some(verdict)) = (mapped, verdict) else {
                    alive[j] = false;
                    continue;
                };
                ranks[j] += verdict.rank;
                proven[j] |= strong;
                if verdict.weighed {
                    weighed[j].push(word);
                }
                weak[j] |= !verdict.exact;
                if !texts[j].is_empty() || space {
                    texts[j].insert(0, ' ');
                }
                texts[j].insert_str(0, &mapped);
                let rank = |k: usize| match preferred {
                    Some((lang, weight)) if options[k].1.lang == lang => ranks[k] + weight,
                    _ => ranks[k],
                };
                if proven[j] && first.is_none_or(|k: usize| rank(j) > rank(k)) {
                    first = Some(j);
                }
            }
            let Some(j) = first else {
                if alive.contains(&true) {
                    continue;
                }
                break;
            };
            // A typo or a rare form is not enough when another keyboard reads it differently.
            if weak[j] && (0..options.len()).any(|k| alive[k] && texts[k] != texts[j]) {
                break;
            }
            let chosen = options[j].1;
            if !context.ends_with(&texts[j]) {
                exempt.clone_from(&weighed[j]);
                // Identical readings do not have to compete for the edit.
                // Let preceding words choose the keyboard when the output
                // would be the same in Russian and Ukrainian.
                let mut layout = options[j].0;
                if i == 0 && space && matches!(chosen.lang, "ru" | "uk") {
                    for (k, &(other, alternative)) in options.iter().enumerate() {
                        if texts[k] != texts[j]
                            || !alive[k]
                            || !matches!(
                                (chosen.lang, alternative.lang),
                                ("ru", "uk") | ("uk", "ru")
                            )
                        {
                            continue;
                        }
                        let bias = context_bias(context, word, chosen, alternative);
                        let reading = profiles::shared_language(texts[j].trim_end());
                        if bias >= 0.9 || (bias > -0.9 && reading == Some(alternative.lang)) {
                            layout = other;
                            break;
                        }
                    }
                }
                let home = HOME.load(Ordering::Acquire) as HKL;
                let home = layouts[..n as usize].contains(&home).then_some(home);
                best = Some(Correction {
                    layout: cyrillic::keyboard_after(
                        (source.lang, from),
                        (chosen.lang, layout),
                        home,
                        lean_before(context, &texts[j], source, chosen),
                    ),
                    lang: chosen.lang,
                    text: texts[j].clone(),
                });
            }
        }
        let edit = best?;
        let changed: Vec<(&str, &str)> = words
            .iter()
            .zip(edit.text.split_whitespace().rev())
            .filter(|&(&old, new)| old != new)
            .map(|(&old, new)| (old, new))
            .collect();
        if changed
            .iter()
            .any(|(_, new)| !cyrillic::single_script(edit.lang, new))
        {
            return None;
        }
        let vetoed = changed.iter().any(|&(old, _)| {
            !exempt.contains(&old)
                && (old.chars().count() >= 3 || edit.text.trim_end().chars().count() == 2)
                && plain(old)
                && self.protected(from, old)
        });
        (!vetoed).then_some(edit)
    }
    // A search or message editor may expose a composite control as the focus
    // owner. Only follow a directly focused child, never search the window.
    fn editor(&self, owner: IUIAutomationElement) -> Option<IUIAutomationElement> {
        unsafe {
            let kind = owner.CurrentControlType().ok()?;
            if !Self::safe_focus(&owner) {
                return None;
            }
            if [
                UIA_ComboBoxControlTypeId,
                UIA_CustomControlTypeId,
                UIA_GroupControlTypeId,
            ]
            .contains(&kind)
            {
                if let Ok(value) =
                    owner.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                {
                    if value.CurrentIsReadOnly().ok()?.as_bool() {
                        return None;
                    }
                }
                let focus = self
                    .ui
                    .CreatePropertyCondition(UIA_HasKeyboardFocusPropertyId, &true.into())
                    .ok()?;
                if let Ok(child) = owner.FindFirst(TreeScope_Children, &focus) {
                    return Self::safe_focus(&child).then_some(child);
                }
            }
            Some(owner)
        }
    }

    fn safe_focus(field: &IUIAutomationElement) -> bool {
        unsafe {
            field.CurrentHasKeyboardFocus().is_ok_and(|v| v.as_bool())
                && field.CurrentIsPassword().is_ok_and(|v| !v.as_bool())
                && field.CurrentIsEnabled().is_ok_and(|v| v.as_bool())
        }
    }

    // Some providers publish a focus owner before the caret or the last
    // keystroke. Retry only incomplete snapshots, never an edit or a verdict.
    fn field_edit(
        &mut self,
        from: HKL,
        typed: usize,
        space: bool,
        mut focused: impl FnMut(&IUIAutomation) -> Option<IUIAutomationElement>,
        valid: impl Fn() -> bool,
    ) -> Option<Correction> {
        let mut pinned = None;
        let mut pending = None;
        for delay in [0, 40, 90] {
            if delay != 0 {
                thread::sleep(Duration::from_millis(delay));
                if !valid() {
                    return None;
                }
            }
            let Some(owner) = focused(&self.ui) else {
                if pinned.is_some() {
                    return None;
                }
                continue;
            };
            unsafe {
                if [UIA_WindowControlTypeId, UIA_PaneControlTypeId]
                    .contains(&owner.CurrentControlType().ok()?)
                {
                    if pinned.is_some() {
                        return None;
                    }
                    continue;
                }
                let field = self.editor(owner)?;
                if let Some(first) = &pinned {
                    if !self.ui.CompareElements(first, &field).ok()?.as_bool() {
                        return None;
                    }
                } else {
                    pinned = Some(field.clone());
                }
                match self.inspect_field(from, typed, space, &field, pending.as_ref())? {
                    Inspection::Pending(snapshot) => pending = Some(snapshot),
                    Inspection::Ready(edit) => {
                        let current = self.editor(focused(&self.ui)?)?;
                        return (self.ui.CompareElements(&field, &current).ok()?.as_bool()
                            && valid())
                        .then_some(edit);
                    }
                }
            }
        }
        None
    }

    fn inspect_field(
        &mut self,
        from: HKL,
        typed: usize,
        space: bool,
        field: &IUIAutomationElement,
        pending: Option<&AwaitSpace>,
    ) -> Option<Inspection> {
        unsafe {
            let kind = field.CurrentControlType().ok()?;
            let standard = [UIA_EditControlTypeId, UIA_DocumentControlTypeId].contains(&kind);
            if !standard
                && ![
                    UIA_ComboBoxControlTypeId,
                    UIA_GroupControlTypeId,
                    UIA_CustomControlTypeId,
                ]
                .contains(&kind)
            {
                return None;
            }
            let value = field
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok();
            if let Some(value) = &value {
                if value.CurrentIsReadOnly().ok()?.as_bool() {
                    return None;
                }
            }
            // Custom editors must prove editability. An editable combo box
            // also has to expose the actual text range, not just a list value.
            let need_edit = !standard || value.is_none();
            if need_edit && !(kind == UIA_ComboBoxControlTypeId && value.is_some()) {
                field
                    .GetCurrentPatternAs::<IUIAutomationTextEditPattern>(UIA_TextEditPatternId)
                    .ok()?;
            }
            let text = field
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let caret = || {
                let ranges = text.GetSelection().ok()?;
                if ranges.Length().ok()? != 1 {
                    return None;
                }
                let r = ranges.GetElement(0).ok()?;
                (r.CompareEndpoints(
                    TextPatternRangeEndpoint_Start,
                    &r,
                    TextPatternRangeEndpoint_End,
                )
                .ok()?
                    == 0)
                    .then_some(r)
            };
            let old = caret()?;
            if need_edit {
                let attr = old.GetAttributeValue(UIA_IsReadOnlyAttributeId).ok()?;
                if attr.Anonymous.Anonymous.vt != windows::Win32::System::Variant::VT_BOOL
                    || bool::try_from(&attr).ok()?
                {
                    return None;
                }
            }
            let document = text.DocumentRange().ok()?;
            let start_edge = TextPatternRangeEndpoint_Start;
            let end_edge = TextPatternRangeEndpoint_End;
            if old
                .CompareEndpoints(start_edge, &document, start_edge)
                .ok()?
                < 0
            {
                return None;
            }
            // Chromium can represent the same visual end as two tree positions.
            // Accept the outer position only when they have no intervening text.
            let end = old.CompareEndpoints(end_edge, &document, end_edge).ok()?;
            if end > 0 {
                let gap = old.Clone().ok()?;
                gap.MoveEndpointByRange(start_edge, &document, end_edge)
                    .ok()?;
                if !gap.GetText(1).ok()?.is_empty() {
                    return None;
                }
            }
            if !space && end < 0 {
                let after = old.Clone().ok()?;
                after
                    .MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, 1)
                    .ok()?;
                if after
                    .GetText(2)
                    .ok()?
                    .to_string()
                    .chars()
                    .any(|c| !c.is_whitespace())
                {
                    return None;
                }
            }
            let r = old.Clone().ok()?;
            r.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -CONTEXT)
                .ok()?;
            // UIA character movement can cross into a neighboring editor.
            if r.CompareEndpoints(start_edge, &document, start_edge).ok()? < 0 {
                r.MoveEndpointByRange(start_edge, &document, start_edge)
                    .ok()?;
            }
            let raw = r.GetText(CONTEXT + 1).ok()?.to_string();
            // Chromium preserves a trailing typed space as NBSP. Score it as
            // Space but verify the exact original characters before replacement.
            let context = raw.replace('\u{a0}', " ");
            if context.encode_utf16().count() > CONTEXT as usize {
                return None;
            }
            // The input can move the caret on its own (e.g. autocomplete).
            // On a retry require the identical prefix at the same position,
            // allowing only the one expected Space, including a browser NBSP.
            if space {
                let missing = !context.ends_with(' ');
                let mut prefix = context.strip_suffix(' ').unwrap_or(&context);
                if missing && context.encode_utf16().count() == CONTEXT as usize {
                    r.MoveEndpointByUnit(start_edge, TextUnit_Character, 1)
                        .ok()?;
                    prefix = &prefix[prefix.chars().next()?.len_utf8()..];
                }
                if let Some(previous) = pending {
                    if previous.prefix != prefix
                        || previous
                            .anchor
                            .CompareEndpoints(start_edge, &r, start_edge)
                            .ok()?
                            != 0
                    {
                        return None;
                    }
                }
                if missing {
                    if prefix.is_empty() {
                        return None;
                    }
                    return Some(Inspection::Pending(AwaitSpace {
                        prefix: prefix.to_owned(),
                        anchor: r,
                    }));
                }
            }
            let recent = recent_text(&context, typed)?;
            let correction = if recent.len() == context.len() {
                self.candidate(&context, from, space)?
            } else {
                self.candidate_in(&context, recent, from, space)?
            };
            let len = correction.text.chars().count();
            let start = raw.char_indices().rev().nth(len - 1)?.0;
            let original = &raw[start..];
            let range = old.Clone().ok()?;
            range
                .MoveEndpointByUnit(
                    TextPatternRangeEndpoint_Start,
                    TextUnit_Character,
                    -(len as i32),
                )
                .ok()?;
            if range.GetText(CONTEXT + 1).ok()?.to_string() != original
                || range
                    .CompareEndpoints(start_edge, &document, start_edge)
                    .ok()?
                    < 0
                || !old.Compare(&caret()?).ok()?.as_bool()
                || !Self::safe_focus(field)
            {
                return None;
            }
            Some(Inspection::Ready(correction))
        }
    }
    fn correct(&mut self, core: &Core, check: Check) -> Option<()> {
        let Check { id, win, space, .. } = check;
        unsafe {
            let mut pid = 0;
            if GetWindowThreadProcessId(win as _, &mut pid) == 0 || pid == std::process::id() {
                return None;
            }
            // Hosted controls can have their own input thread and layout.
            let mut editor_pid = 0;
            let tid = GetWindowThreadProcessId(check.focus as _, &mut editor_pid);
            let cfg = core.settings().translate;
            if tid == 0 || editor_pid == std::process::id() || !cfg.layout_fix {
                return None;
            }
            if !cfg.layout_exclusions.is_empty() {
                let excluded = |id| {
                    let exe = executable(id)?;
                    Some(
                        cfg.layout_exclusions
                            .iter()
                            .any(|n| n.to_lowercase() == exe),
                    )
                };
                if excluded(pid)? || (pid != editor_pid && excluded(editor_pid)?) {
                    return None;
                }
            }
            let from = GetKeyboardLayout(tid);
            profile(from)?;
            remember_keyboard(from);
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if GetGUIThreadInfo(tid, &mut info) == 0 || info.hwndFocus as usize != check.focus {
                return None;
            }
            let valid = || {
                let mut now = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                current(core, id, win)
                    && GetKeyboardLayout(tid) == from
                    && GetGUIThreadInfo(tid, &mut now) != 0
                    && now.hwndFocus as usize == check.focus
            };
            let correction = if native_edit::needs_native_caret(&self.ui, check.focus) {
                self.native_edit(check.focus, from, check.typed, space, valid)
            } else {
                self.field_edit(
                    from,
                    check.typed,
                    space,
                    |ui| ui.GetFocusedElement().ok(),
                    valid,
                )
            }?;
            if inject::replace_word(win, &correction.text, valid) {
                if valid() {
                    PostMessageW(
                        info.hwndFocus,
                        WM_INPUTLANGCHANGEREQUEST,
                        0,
                        correction.layout as isize,
                    );
                    let _ = SERIAL.compare_exchange(
                        id,
                        id.wrapping_add(1),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
            }
            Some(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "run with bench/browser_layout.py on an isolated Windows desktop"]
    fn browser_editor() {
        let handle =
            std::env::var("AERRA_LAYOUT_TEST_WINDOW").expect("run with bench/browser_layout.py");
        let hwnd = windows::Win32::Foundation::HWND(handle.parse::<usize>().unwrap() as _);
        let mut services = Services::open().unwrap();
        let mut layouts = [std::ptr::null_mut(); 64];
        let count = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let en = layouts[..count as usize]
            .iter()
            .copied()
            .find(|&l| profile(l).is_some_and(|p| p.lang == "en"))
            .unwrap();
        let root = unsafe { services.ui.ElementFromHandle(hwnd).unwrap() };
        assert!(
            unsafe { root.CurrentName().unwrap().to_string() }.starts_with("Aerra editor fixture")
        );
        let focus = unsafe {
            services
                .ui
                .CreatePropertyCondition(UIA_HasKeyboardFocusPropertyId, &true.into())
                .unwrap()
        };
        let expected = std::env::var("AERRA_LAYOUT_TEST_EXPECT").unwrap();
        if let Ok(handle) = std::env::var("AERRA_LAYOUT_NATIVE") {
            let handle = handle.parse::<usize>().unwrap();
            assert!(native_edit::needs_native_caret(&services.ui, handle));
            let tid = unsafe { GetWindowThreadProcessId(hwnd.0 as _, std::ptr::null_mut()) };
            let valid = || unsafe {
                let mut info = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                GetGUIThreadInfo(tid, &mut info) != 0
                    && info.hwndFocus as usize == handle
                    && GetAncestor(info.hwndFocus, GA_ROOT) == hwnd.0 as _
            };
            assert!(valid());
            let edit = services.native_edit(handle, en, 7, true, valid);
            assert_eq!(
                edit.map(|e| e.text),
                (expected == "edit").then(|| "привет ".to_string())
            );
            assert!(services
                .native_edit(handle, en, 7, true, || false)
                .is_none());
            return;
        }
        let mut found = false;
        let mut attempt = 0;
        let result = services.field_edit(
            en,
            7,
            true,
            |_| {
                attempt += 1;
                if attempt == 2 && matches!(expected.as_str(), "space" | "moved") {
                    let marker =
                        std::path::PathBuf::from(std::env::var_os("AERRA_LAYOUT_STEP").unwrap());
                    std::fs::write(&marker, b"ready").unwrap();
                    let deadline = Instant::now() + Duration::from_secs(3);
                    while !marker.with_extension("done").exists() {
                        assert!(Instant::now() < deadline, "fixture did not update");
                        thread::sleep(Duration::from_millis(5));
                    }
                }
                if expected == "late" && attempt <= 2 {
                    return Some(root.clone());
                }
                let field = unsafe { root.FindFirst(TreeScope_Descendants, &focus).ok() }?;
                found = true;
                Some(field)
            },
            || true,
        );
        assert!(found, "fixture did not expose a focused control");
        if matches!(expected.as_str(), "space" | "moved") {
            assert!(attempt >= 2, "expected a delayed field update");
            assert_eq!(
                result.map(|edit| edit.text),
                (expected == "space").then(|| "привет ".to_string())
            );
        } else if expected == "edit" || expected == "late" {
            let edit = result.unwrap();
            assert_eq!(edit.text, "привет ");
            assert_eq!(profile(edit.layout).unwrap().lang, "ru");
            let mut calls = 0;
            let lost = services.field_edit(
                en,
                7,
                true,
                |_| {
                    calls += 1;
                    if calls == 1 {
                        return None;
                    }
                    unsafe { root.FindFirst(TreeScope_Descendants, &focus).ok() }
                },
                || false,
            );
            assert!(lost.is_none() && calls == 1, "stale retry");
            let changed = services.field_edit(
                en,
                7,
                true,
                |_| {
                    calls += 1;
                    if calls == 2 {
                        unsafe { root.FindFirst(TreeScope_Descendants, &focus).ok() }
                    } else {
                        Some(root.clone())
                    }
                },
                || true,
            );
            assert!(changed.is_none() && calls == 3, "focus changed before edit");
        } else {
            assert_eq!(expected, "skip");
            assert!(result.is_none());
        }
    }
    // The standard Windows layouts, letter keys only, for tests that run anywhere.
    const KEYS: [(&str, &str); 3] = [
        ("en", "qwertyuiop[]asdfghjkl;'zxcvbnm,."),
        ("ru", "йцукенгшщзхъфывапролджэячсмитьбю"),
        ("uk", "йцукенгшщзхїфівапролджєячсмитьбю"),
    ];

    fn keys(word: &str, from: &str, to: &str) -> Option<String> {
        let row = |lang| {
            KEYS.iter()
                .find(|k| k.0 == lang)
                .unwrap()
                .1
                .chars()
                .collect::<Vec<_>>()
        };
        let (a, b) = (row(from), row(to));
        word.chars()
            .map(|c| Some(b[a.iter().position(|&x| x == c)?]))
            .collect()
    }

    fn verdict(from: &str, to: &str, typed: &str, space: bool, opening: bool) -> Option<Verdict> {
        let meant = keys(typed, from, to)?;
        let typed_reading = Reading::new(
            lexicon::lexicon(from),
            profiles::lookup(from).unwrap(),
            typed,
        );
        let meant_reading =
            Reading::new(lexicon::lexicon(to), profiles::lookup(to).unwrap(), &meant);
        let situation = Situation {
            len: typed.chars().count(),
            space,
            follows: false,
            opening,
        };
        fixable(situation, &typed_reading, &meant_reading)
    }

    #[test]
    fn a_typo_never_becomes_a_word_of_nothing() {
        // The report: "flufy" on the English keyboard became "адган".
        for (space, opening) in [(true, true), (true, false), (false, true)] {
            for to in ["ru", "uk"] {
                assert!(verdict("en", to, "flufy", space, opening).is_none());
            }
        }
        // Real words on the wrong keyboard still are fixed.
        for (from, to, typed) in [
            ("en", "ru", "ghbdtn"),
            ("en", "uk", "ghbdsn"),
            ("ru", "en", "руддщ"),
        ] {
            assert!(verdict(from, to, typed, true, true).is_some(), "{typed}");
            assert!(verdict(from, to, typed, false, true).is_some(), "{typed}");
        }
        // A pause in the middle of a word of his own language is not the end of it.
        for (from, to, typed) in [("en", "ru", "comp"), ("ru", "en", "прив")] {
            assert!(verdict(from, to, typed, false, true).is_none(), "{typed}");
        }
    }

    // Every third common word with one typo of each kind, on its own keyboard. Only
    // a typo that is itself a very common word on the other keyboard may change,
    // such as "умут" ("умрут") into "even". No Windows layouts needed.
    #[test]
    fn typos_of_common_words_stay_as_typed() {
        let mut checked = 0;
        let mut changed = Vec::new();
        for (from, to) in [("en", "ru"), ("en", "uk"), ("ru", "en"), ("uk", "en")] {
            let lexicon = lexicon::lexicon(from).unwrap();
            let row: Vec<char> = KEYS
                .iter()
                .find(|k| k.0 == from)
                .unwrap()
                .1
                .chars()
                .collect();
            let letters: Vec<char> = row.iter().copied().filter(|c| c.is_alphabetic()).collect();
            let mut common = Vec::new();
            lexicon.each(|word, zipf| {
                if zipf >= 4.0
                    && (5..=12).contains(&word.chars().count())
                    && keys(word, from, to).is_some()
                {
                    common.push(word.to_owned());
                }
            });
            assert!(common.len() > 2000, "{from}: {}", common.len());
            for word in common.iter().step_by(3) {
                let chars: Vec<char> = word.chars().collect();
                let i = 1 + word.len() % (chars.len() - 2);
                let near = letters[(letters.iter().position(|&c| c == chars[i]).unwrap_or(0) + 1)
                    % letters.len()];
                let mut typos = vec![
                    [&chars[..i], &chars[i + 1..]].concat(),
                    [&chars[..=i], &chars[i..]].concat(),
                    [&chars[..i], &[near], &chars[i + 1..]].concat(),
                ];
                if chars[i] != chars[i + 1] {
                    typos.push([&chars[..i], &[chars[i + 1], chars[i]], &chars[i + 2..]].concat());
                }
                for typo in typos {
                    let typo: String = typo.into_iter().collect();
                    for (space, opening) in [(true, true), (false, true)] {
                        if verdict(from, to, &typo, space, opening).is_some() {
                            changed.push(format!(
                                "{word} -> {typo} -> {}",
                                keys(&typo, from, to).unwrap()
                            ));
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 20_000, "{checked}");
        println!("{} of {checked}: {changed:?}", changed.len());
        assert!(
            changed.len() * 1000 <= checked,
            "{} of {checked}: {changed:?}",
            changed.len()
        );
    }

    #[test]
    fn only_a_plain_word() {
        assert!(plain("рщц") && plain("Руддщ"));
        for bad in ["X42A", "test.exe", "http://word", "aBcDe", "API", "ФКУ", ""] {
            assert!(!plain(bad));
        }
    }
    #[test]
    fn installed_layouts_convert_without_typing_or_changing_focus() {
        let mut layouts = [std::ptr::null_mut(); 64];
        let count = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let lookup = |lang: &str| {
            layouts[..count as usize]
                .iter()
                .copied()
                .find(|&l| profile(l).is_some_and(|p| p.lang == lang))
        };
        if let (Some(ru), Some(en)) = (lookup("ru"), lookup("en")) {
            assert_eq!(convert("руддщ", ru, en).as_deref(), Some("hello"));
            assert_eq!(convert("Ghbdtn", en, ru).as_deref(), Some("Привет"));
        }
    }

    #[test]
    #[ignore = "requires installed Windows EN and RU layouts"]
    fn detect_real_layouts_without_input() {
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let find = |lang: &str| {
            layouts[..n as usize]
                .iter()
                .copied()
                .find(|&l| profile(l).is_some_and(|p| p.lang == lang))
                .unwrap()
        };
        let mut s = Services::open().unwrap();
        assert_eq!(
            s.candidate("руддщ ", find("ru"), true).unwrap().text,
            "hello "
        );
        assert_eq!(
            s.candidate("ghbdtn ", find("en"), true).unwrap().text,
            "привет "
        );
        assert!(s.candidate("hello ", find("en"), true).is_none());
    }
    #[test]
    fn words_before_an_edit_choose_between_russian_and_ukrainian() {
        let (ru, uk) = (
            profiles::lookup("ru").unwrap(),
            profiles::lookup("uk").unwrap(),
        );
        // Nothing before the edit, on the line or in the field.
        assert_eq!(lean_before("єтом ", "этом ", uk, ru), 0.0);
        assert_eq!(lean_before("це він\nєтом ", "этом ", uk, ru), 0.0);
        assert!(lean_before("что ты сделал єтом ", "этом ", uk, ru) > 0.0);
        assert!(lean_before("що він робить єтом ", "этом ", uk, ru) < 0.0);
        // Browser editors use non-breaking spaces, two bytes each.
        assert!(lean_before("що він робить\u{a0}єтом ", "этом ", uk, ru) < 0.0);
        // Words both languages share do not decide, the ones before them do.
        for shared in ["я", "у", "так", "до", "на", "в", "реально"] {
            assert_eq!(
                lean_before(&format!("{shared} єтом "), "этом ", uk, ru),
                0.0,
                "{shared}"
            );
        }
        assert!(lean_before("він так до єтом ", "этом ", uk, ru) < 0.0);
        // Words the edit leaves as they are still count.
        assert!(lean_before("що він робить єтом ", "робить этом ", uk, ru) < 0.0);
    }
    #[test]
    #[ignore = "requires installed Windows RU and UK layouts"]
    fn russian_on_the_ukrainian_keyboard_moves_to_russian_without_input() {
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let find = |lang: &str| {
            layouts[..n as usize]
                .iter()
                .copied()
                .find(|&l| profile(l).is_some_and(|p| p.lang == lang))
                .unwrap()
        };
        let (ru, uk) = (find("ru"), find("uk"));
        let mut s = Services::open().unwrap();
        for (from, line, text, after) in [
            (uk, "єтом ", "этом ", ru),
            (uk, "Да реально єтом ", "этом ", ru),
            (uk, "я єтом ", "этом ", ru),
            (uk, "поєтому ", "поэтому ", ru),
            (uk, "віполняй ", "выполняй ", ru),
            (uk, "это новые программі ", "программы ", ru),
            (uk, "що він робить єтом ", "этом ", uk),
        ] {
            let word = line.split_whitespace().next_back().unwrap();
            let edit = s
                .candidate_in(line, &format!("{word} "), from, true)
                .expect(line);
            assert_eq!(
                (edit.text.as_str(), edit.layout == after),
                (text, true),
                "{line}"
            );
        }
    }
    #[test]
    fn only_a_continuous_run_can_be_corrected() {
        let letter = Check {
            id: 1,
            win: 1,
            focus: 2,
            typed: 0,
            space: false,
            erase: false,
            armed: false,
            at: Instant::now(),
        };
        let first = letter.advance(None);
        let boundary = Check {
            id: 2,
            space: true,
            ..letter
        };
        assert!(boundary.advance(None).is_none());
        assert!(Check {
            focus: 3,
            ..boundary
        }
        .advance(first)
        .is_none());
        // A click or a navigation key between the letter and the space breaks the serial.
        assert!(Check { id: 3, ..boundary }.advance(first).is_none());
        let next = Check { id: 3, ..letter }
            .advance(boundary.advance(first))
            .unwrap();
        assert!(next.armed && next.typed == 3);
        assert_eq!(recent_text("рщц фку нщг ", 4), Some("нщг "));
        assert_eq!(recent_text("руддщ ", 3), Some(""));
        assert_eq!(recent_text("рщц фку нщг ", 1), Some(""));
    }

    #[test]
    fn a_word_changed_while_typing_is_still_one_run() {
        // 'l' letter, '<' Backspace, '_' Space, '.' any key that breaks the run, digits: seconds before.
        let run = |keys: &str| {
            let (mut last, mut id, mut at) = (None::<Check>, 0, Instant::now());
            for key in keys.chars() {
                if let Some(wait) = key.to_digit(16) {
                    at += Duration::from_secs(wait.into());
                    continue;
                }
                id += 1;
                if key == '.' {
                    continue;
                }
                last = Check {
                    id,
                    win: 1,
                    focus: 2,
                    typed: 0,
                    space: key == '_',
                    erase: key == '<',
                    armed: false,
                    at,
                }
                .advance(last);
            }
            last.map(|c| (c.typed, c.armed))
        };
        // "віполнч", two letters erased, "няй" and a space: the whole word is his.
        assert_eq!(run("lllllll<<lll_"), Some((9, true)));
        assert_eq!(recent_text("текст віполняй ", 9), Some("віполняй "));
        // A pause after an erased letter is not the end of a word.
        assert_eq!(run("lllll<"), Some((4, false)));
        // Thinking in the middle of a word is fine, coming back much later is not.
        assert_eq!(run("lllll5lll_"), Some((9, true)));
        assert_eq!(run("lllllblll_"), Some((4, true)));
        // Erasing past the typed letters reaches older text, which stays protected.
        assert_eq!(run("ll<<<<lll_"), Some((4, true)));
        assert_eq!(recent_text("старий ", 4), Some(""));
        assert_eq!(run("llll.lll_"), Some((4, true)));
        assert_eq!(run("lll<<<_"), Some((1, true)));
        assert_eq!(recent_text("слово ", 1), Some(""));
    }

    #[test]
    fn clipped_first_word_is_not_a_candidate() {
        assert_eq!(
            suffix(&format!("{} рщц ", "a".repeat(59)), true),
            Some("рщц")
        );
        assert_eq!(suffix(&"a".repeat(64), false), None);
        assert_eq!(suffix("one\ntwo ", true), Some("two"));
        assert_eq!(suffix("one", true), None);
    }

    #[test]
    #[ignore = "requires installed Windows EN, RU and UK layouts"]
    fn three_layouts_without_input() {
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let find = |lang: &str| {
            layouts[..n as usize]
                .iter()
                .copied()
                .find(|&l| profile(l).is_some_and(|p| p.lang == lang))
                .unwrap()
        };
        let en = find("en");
        let ru = find("ru");
        let uk = find("uk");
        let mut s = Services::open().unwrap();
        assert!(s.candidate_in("набор рун ", "рун ", ru, true).is_none());
        let mut without_packs = Services::open().unwrap();
        without_packs.factory = None;
        // The text is certain even when the next keyboard is ambiguous.
        assert_eq!(s.candidate("ntrcn ", en, true).unwrap().text, "текст ");
        for (prefix, expected) in [("ось цей", uk), ("вот этот", ru)] {
            let context = format!("{prefix} ntrcn ");
            let edit = s.candidate_in(&context, "ntrcn ", en, true).unwrap();
            assert_eq!(edit.text, "текст ");
            assert_eq!(edit.layout, expected);
        }
        // A shared spelling must not leave the wrong keyboard for the next word.
        let restored = s.candidate("lfkmit ", en, true).unwrap();
        assert_eq!((restored.text.as_str(), restored.layout), ("дальше ", ru));
        assert!(s.candidate("дальше выполняй ", ru, true).is_none());
        assert_eq!(
            s.candidate("віполняй ", uk, true).unwrap().text,
            "выполняй "
        );
        for (layout, prefix) in [(ru, "все вып"), (uk, "це від")] {
            assert!(s.candidate(prefix, layout, false).is_none());
        }
        for token in ["src ", "tls "] {
            assert!(without_packs.candidate(token, en, true).is_none());
        }
        assert!(without_packs
            .candidate_in("набор рун ", "рун ", ru, true)
            .is_none());
        assert!(without_packs.candidate("набор рун ", ru, true).is_none());
        assert!(without_packs
            .candidate_in("набор рун", "рун", ru, false)
            .is_none());
        for (from, to, typed, expected) in [
            (ru, en, "рщц ", "how "),
            (ru, en, "рун ", "hey "),
            (ru, en, "Рун ", "Hey "),
            (ru, en, "рун", "hey"),
            (ru, en, "hello рун ", "hey "),
            (uk, en, "рун ", "hey "),
            (ru, en, "фку ", "are "),
            (ru, en, "нщг ", "you "),
            (ru, en, "Рщц фку нщг ", "How are you "),
            (ru, en, "рщц фку нщг", "how are you"),
            (ru, en, "текст рщц фку нщг ", "how are you "),
            (ru, en, "я рщц ", "how "),
            (ru, en, "ты рщц ", "how "),
            (ru, en, "ну рщц ", "how "),
            (ru, en, "рщц не фку нщг ", "are you "),
            (ru, en, "не рщц фку нщг ", "how are you "),
            (uk, en, "рщц фку нщг ", "how are you "),
            (en, ru, "rfr ltkf ", "как дела "),
            (en, ru, "ghbdtn ", "привет "),
            (en, uk, "ghbdsn ", "привіт "),
            (en, uk, "lzre. ", "дякую "),
            (en, uk, "Lzre. ", "Дякую "),
            (en, ru, "[jhjij ", "хорошо "),
            (en, uk, "zr cghfdb ", "як справи "),
        ] {
            let got = s.candidate(typed, from, typed.ends_with(' '));
            let (edit, layout) =
                quick::test_suggest(&mut s, from, typed, typed.chars().count()).unwrap();
            assert_eq!((edit.as_str(), layout), (expected, to), "{typed}");
            let offline = without_packs.candidate(typed, from, typed.ends_with(' '));
            assert_eq!(
                offline.as_ref().map(|c| (c.layout, c.text.as_str())),
                Some((to, expected)),
                "{typed}"
            );
            assert_eq!(
                got.as_ref().map(|c| (c.layout, c.text.as_str())),
                Some((to, expected)),
                "{typed}"
            );
        }
        // A RU<->UK fix with nothing before it moves the keyboard, with or
        // without spelling packs.
        for (from, to, typed, expected) in [
            (ru, uk, "привыт ", "привіт "),
            (uk, ru, "віход ", "выход "),
            (uk, ru, "віполняй ", "выполняй "),
        ] {
            for services in [&mut s, &mut without_packs] {
                let got = services.candidate(typed, from, true).expect(typed);
                assert_eq!((got.text.as_str(), got.layout), (expected, to), "{typed}");
            }
        }
        for (from, typed) in [
            (ru, "ты "),
            (uk, "ті "),
            (uk, "ти "),
            (ru, "дым "),
            (uk, "дім "),
            (ru, "воды "),
            (uk, "воді "),
            (uk, "ти знаєш що це "),
            (ru, "ты знаешь что это "),
            (ru, "из рук "),
            (uk, "рук "),
            (ru, "набор рун "),
            (ru, "значение рун "),
            (en, "tot "),
            (en, "hello "),
            (ru, "как дела "),
            (uk, "як справи "),
            (en, "git "),
            (en, "nt rfr.exe "),
            (en, "test.exe "),
            (en, "us. "),
            (en, "vs. "),
            (uk, "тут "),
            (ru, "еще "),
            (en, "hello. "),
            (en, "foo[bar] "),
            (ru, "рщц  "),
            (ru, "рщ"),
            (ru, "ФКУ "),
            (en, "zr "),
            (ru, "https://рщц "),
            (en, "ghbdtn_123 "),
            (en, "gHbDtN "),
            // A typo of a known word is his, whatever the other keyboard makes of it.
            (en, "flufy "),
            (en, "flufy"),
            (en, "the cat is flufy "),
            (en, "flufy, "),
            (en, "helo "),
            (en, "sdk "),
            (en, "lyubym "),
            (en, "sluzhby "),
            (ru, "аферй "),
            (ru, "В нем вы птшете "),
            (uk, "туушка "),
            (uk, "Доки Більбо підбирав камінці, пвук "),
        ] {
            assert!(
                s.candidate(typed, from, typed.ends_with(' ')).is_none(),
                "{typed}"
            );
        }
    }

    #[test]
    #[ignore = "run with a separate local keyboard fixture"]
    fn layout_transitions() {
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let find = |lang: &str| {
            layouts[..n as usize]
                .iter()
                .copied()
                .find(|&l| profile(l).is_some_and(|p| p.lang == lang))
                .unwrap()
        };
        let en = find("en");
        let ru = find("ru");
        let uk = find("uk");
        let mut s = Services::open().unwrap();
        let mut stats = std::collections::BTreeMap::new();
        let path = std::env::var("AERRA_LAYOUT_SAMPLE").unwrap();
        let data = std::fs::read_to_string(path).unwrap();
        for row in data.lines() {
            let (lang, line) = row.split_once('\t').unwrap();
            if lang == "en" {
                continue;
            }
            assert!(matches!(lang, "ru" | "uk"));
            let from = find(lang);
            let other = if from == ru { uk } else { ru };
            let mut prefix = String::new();
            for word in line.split_whitespace() {
                let stat = stats.entry(lang).or_insert([0usize; 9]);
                let raw = format!("{prefix}{word} ");
                stat[0] += 1;
                if let Some(edit) = s.candidate(&raw, from, true) {
                    println!("false edit {word} -> {}", edit.text);
                    stat[1] += 1;
                }
                for (i, _) in word.char_indices().skip(1) {
                    let pre = format!("{prefix}{}", &word[..i]);
                    if pre.chars().count() < 3 {
                        continue;
                    }
                    stat[2] += 1;
                    if s.candidate(&pre, from, false).is_some() {
                        stat[3] += 1;
                    }
                }
                if let Some(wrong) = remap(word, from, en) {
                    let scrambled = format!("{wrong} ");
                    let context = format!("{prefix}{scrambled}");
                    if remap(word, from, other).as_deref() == Some(word) && !prefix.is_empty() {
                        stat[4] += 1;
                        if let Some(edit) = s.candidate_in(&context, &scrambled, en, true) {
                            if edit.text.trim() == word {
                                stat[if edit.layout == from { 5 } else { 6 }] += 1;
                            }
                        }
                    }
                }
                if let Some(wrong) = remap(word, from, other).filter(|x| x != word) {
                    let scrambled = format!("{wrong} ");
                    let context = format!("{prefix}{scrambled}");
                    stat[7] += 1;
                    let c = s.candidate_in(&context, &scrambled, other, true);
                    if c.as_ref()
                        .is_some_and(|e| e.layout == from && e.text.trim() == word)
                    {
                        stat[8] += 1;
                    }
                }
                prefix = raw;
            }
        }
        println!("words, false edits, pauses, false pauses, shared with prefix, right layout, wrong layout, distinct, fixed: {stats:?}");
    }

    // Run after bench/layout_testset.py with AERRA_LAYOUT_EVAL pointing to tune.tsv or
    // held.tsv. Prints, per kind and keyboard pair, how many right words were edited
    // and how many wrong-keyboard words were restored. AERRA_LAYOUT_EVAL_FAILS names a
    // file for the failures, for the tuning part only. No typing, no focus change.
    #[test]
    #[ignore = "requires installed EN, RU and UK layouts and bench/layout_testset.py"]
    fn layout_eval() {
        use std::fmt::Write as _;
        let data = std::fs::read_to_string(std::env::var("AERRA_LAYOUT_EVAL").unwrap()).unwrap();
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let find = |lang: &str| {
            layouts[..n as usize]
                .iter()
                .copied()
                .find(|&l| profile(l).is_some_and(|p| p.lang == lang))
                .unwrap()
        };
        let mut s = Services::open().unwrap();
        // [cases, edits, exact restorations, skipped]
        let mut stats = std::collections::BTreeMap::<(String, String), [usize; 4]>::new();
        let mut totals = std::collections::BTreeMap::<(bool, String), [usize; 4]>::new();
        let mut fails = String::new();
        let mut times = Vec::new();
        for row in data.lines() {
            let cols: Vec<&str> = row.split('\t').collect();
            let [kind, lang, active, prefix, word, space] = cols[..] else {
                panic!("{row}")
            };
            let (to, from) = (find(lang), find(active));
            let right = lang == active;
            let pair = format!("{lang}>{active}");
            let typed = if right {
                Some(word.to_owned())
            } else {
                remap(word, to, from)
            };
            let stat = stats.entry((kind.to_owned(), pair.clone())).or_default();
            let total = totals.entry((right, pair)).or_default();
            let Some(typed) = typed.filter(|t| right || t != word) else {
                stat[3] += 1;
                total[3] += 1;
                continue;
            };
            let space = space == "1";
            let recent = format!("{typed}{}", if space { " " } else { "" });
            let context = format!("{prefix}{recent}");
            let started = Instant::now();
            let edit = s.candidate_in(&context, &recent, from, space);
            times.push(started.elapsed());
            stat[0] += 1;
            total[0] += 1;
            if let Some(edit) = edit {
                stat[1] += 1;
                total[1] += 1;
                let exact = !right && edit.text.trim_end() == word;
                if exact {
                    stat[2] += 1;
                    total[2] += 1;
                } else {
                    let _ = writeln!(
                        fails,
                        "{kind}\t{lang}>{active}\t{prefix}{typed}\t=> {}",
                        edit.text
                    );
                }
            } else if !right {
                let _ = writeln!(
                    fails,
                    "{kind}\t{lang}>{active}\t{prefix}{typed}\tmissed {word}"
                );
            }
        }
        if let Ok(path) = std::env::var("AERRA_LAYOUT_EVAL_FAILS") {
            std::fs::write(path, fails).unwrap();
        }
        println!("kind pair: cases, edits, exact, skipped");
        for ((kind, pair), [cases, edits, exact, skipped]) in &stats {
            println!("{kind:20} {pair} {cases:5} {edits:5} {exact:5} {skipped:4}");
        }
        for ((right, pair), [cases, edits, exact, _]) in &totals {
            if *right {
                println!(
                    "RIGHT {pair} {cases} words, {edits} false edits, {:.2} per 1000",
                    1000.0 * *edits as f64 / *cases as f64
                );
            } else {
                println!(
                    "WRONG {pair} {cases} words, {exact} fixed ({:.1}%), {} bad edits",
                    100.0 * *exact as f64 / *cases as f64,
                    edits - exact
                );
            }
        }
        times.sort();
        let mean = times.iter().sum::<Duration>() / times.len() as u32;
        println!(
            "check time mean {mean:?} p99 {:?} max {:?}",
            times[times.len() * 99 / 100],
            times.last().unwrap()
        );
    }

    // The evidence `fixable` sees, one row per test case and other keyboard, to tune
    // the rule offline: AERRA_LAYOUT_EVAL=tune.tsv AERRA_LAYOUT_FEATURES=out.tsv.
    #[test]
    #[ignore = "requires installed EN, RU and UK layouts and bench/layout_testset.py"]
    fn layout_features() {
        use std::fmt::Write as _;
        let data = std::fs::read_to_string(std::env::var("AERRA_LAYOUT_EVAL").unwrap()).unwrap();
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let find = |lang: &str| {
            layouts[..n as usize]
                .iter()
                .copied()
                .find(|&l| profile(l).is_some_and(|p| p.lang == lang))
                .unwrap()
        };
        let f = |x: Option<f32>| x.map_or("-".to_owned(), |z| format!("{z:.2}"));
        let mut out = String::new();
        for row in data.lines() {
            let cols: Vec<&str> = row.split('\t').collect();
            let [kind, lang, active, prefix, word, space] = cols[..] else {
                panic!("{row}")
            };
            let from = find(active);
            let Some(typed) = (if lang == active {
                Some(word.to_owned())
            } else {
                remap(word, find(lang), from)
            }) else {
                continue;
            };
            let source = profile(from).unwrap();
            let context = format!("{prefix}{typed}{}", if space == "1" { " " } else { "" });
            let t = Reading::new(lexicon::lexicon(active), source, &typed);
            for other in ["en", "ru", "uk"] {
                if other == active || cyrillic::pair(active, other) {
                    continue;
                }
                let to = find(other);
                let Some(mapped) = convert(&typed, from, to).filter(|m| *m != typed) else {
                    continue;
                };
                let m = Reading::new(lexicon::lexicon(other), profile(to).unwrap(), &mapped);
                let opening = neutral_or_target_context(&context, &typed, from, to);
                let goal = lang != active && mapped == word;
                let _ = writeln!(
                    out,
                    "{kind}\t{lang}\t{active}\t{other}\t{}\t{space}\t{}\t{}\t{}\t{}\t{}\t{:.1}\t{}\t{}\t{:.1}\t{}\t{mapped}",
                    typed.chars().count(), u8::from(opening), u8::from(goal),
                    f(t.word()), f(t.near()), u8::from(t.extends()), t.score(),
                    f(m.word()), f(m.near()), m.score(), typed
                );
            }
        }
        std::fs::write(std::env::var("AERRA_LAYOUT_FEATURES").unwrap(), out).unwrap();
    }

    // Run after bench/layout_sample.py with AERRA_LAYOUT_SAMPLE pointing to
    // dev.tsv or held.tsv. The fixture never reaches a foreground application.
    #[test]
    #[ignore = "requires installed layouts and an independent local fixture"]
    fn layout_corpus() {
        let path = std::env::var("AERRA_LAYOUT_SAMPLE").unwrap();
        let data = std::fs::read_to_string(path).unwrap();
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        let supported: Vec<_> = layouts[..n as usize]
            .iter()
            .copied()
            .filter_map(|l| Some((profile(l)?.lang, l)))
            .collect();
        let mut stats = std::collections::BTreeMap::new();
        let mut clean_words = [0usize; 2];
        let mut sequential = std::collections::BTreeMap::new();
        let mut text_only = std::collections::BTreeMap::new();
        let mut s = Services::open().unwrap();
        for row in data.lines() {
            let (lang, phrase) = row.split_once('\t').unwrap();
            let target = supported.iter().find(|p| p.0 == lang).unwrap().1;
            for word in phrase.split_whitespace() {
                clean_words
                    [usize::from(s.candidate(&format!("{word} "), target, true).is_some())] += 1;
            }
            for &(other, from) in &supported {
                let stat = stats.entry((lang.to_owned(), other)).or_insert([0usize; 5]);
                let Some(typed) = (if lang == other {
                    Some(phrase.to_owned())
                } else {
                    remap(phrase, target, from)
                }) else {
                    stat[4] += 1;
                    continue;
                };
                if lang != other && phrase == typed {
                    stat[3] += 1;
                    continue;
                }
                // Also simulate a check after EVERY space, including subsequent
                // physical keys following a layout switch. No focus or OS input.
                let seq = sequential
                    .entry((lang.to_owned(), other))
                    .or_insert([0usize; 3]);
                let mut active = from;
                let mut rendered = String::new();
                let mut run = String::new();
                let mut edits = 0;
                for next in phrase.split_whitespace() {
                    let token = if active == target {
                        Some(next.to_owned())
                    } else {
                        remap(next, target, active)
                    };
                    let Some(token) = token else {
                        edits += 1;
                        break;
                    };
                    run.push_str(&token);
                    run.push(' ');
                    let candidate = s.candidate(&run, active, true);
                    if run.encode_utf16().count() <= CONTEXT as usize {
                        let quick = quick::test_suggest(&mut s, active, &run, run.chars().count());
                        assert_eq!(
                            quick
                                .as_ref()
                                .map(|(text, layout)| (text.as_str(), *layout)),
                            candidate.as_ref().map(|c| (c.text.as_str(), c.layout))
                        );
                    }
                    if let Some(c) = candidate {
                        let prefix = run.chars().count() - c.text.chars().count();
                        rendered.extend(run.chars().take(prefix));
                        rendered.push_str(&c.text);
                        active = c.layout;
                        run.clear();
                        edits += 1;
                    }
                }
                rendered.push_str(&run);
                if lang != other && rendered == format!("{phrase} ") {
                    *text_only.entry((lang.to_owned(), other)).or_insert(0usize) += 1;
                }
                if edits == 0 {
                    seq[1] += 1;
                } else if lang != other && active == target && rendered == format!("{phrase} ") {
                    seq[0] += 1;
                } else {
                    seq[2] += 1;
                }
                let actual = format!("{typed} ");
                let got = s.candidate(&actual, from, true);
                let fixed = got.as_ref().map(|c| {
                    let prefix = actual.chars().count() - c.text.chars().count();
                    actual.chars().take(prefix).collect::<String>() + &c.text
                });
                match got {
                    None => stat[1] += 1,
                    Some(c) if c.layout == target && fixed == Some(format!("{phrase} ")) => {
                        stat[0] += 1
                    }
                    Some(_) => stat[2] += 1,
                }
            }
        }
        println!("Text correct regardless of final layout {text_only:?}");
        println!("Each space [exact, no edit, other edit]");
        for (pair, counts) in sequential {
            println!("{pair:?} {counts:?}");
        }
        println!("Clean individual tokens [unmodified, edited] {clean_words:?}");
        println!("intended/active [exact, no edit, other edit, identical keys, unmappable]");
        for (pair, counts) in stats {
            println!("{pair:?} {counts:?}");
        }
    }
}
