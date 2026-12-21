//! Verified layout correction on word boundaries or after a typing pause.
use super::core::{Core, State};
use crate::inject;
mod cyrillic;
mod native_edit;
mod profiles;
pub(super) mod quick;
use profiles::profile;
use std::{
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
// The Russian or Ukrainian keyboard the user last typed on. The fixer never
// switches between those two, so every Cyrillic layout seen here is the user's.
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
    armed: bool,
    at: Instant,
}

impl Check {
    fn advance(self, previous: Option<Self>) -> Option<Self> {
        let prior = previous.filter(|p| {
            p.id.wrapping_add(1) == self.id
                && p.win == self.win
                && p.focus == self.focus
                && self.at.duration_since(p.at) < Duration::from_secs(2)
        });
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

// A space or a pause after three keys arms a check. Shortcuts and navigation break the run
// by advancing the serial without scheduling a new check.
pub fn input(space: bool, letter: bool) {
    if !ON.load(Ordering::Acquire) {
        return;
    }
    let id = SERIAL.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    if !space && !letter {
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

fn frequency_bonus(ppm: u32) -> f32 {
    2.5 * (ppm as f32).ln_1p()
}

fn strong_word(ppm: u32, original_score: f32) -> bool {
    ppm >= 50 || (ppm > 0 && original_score < 18.0)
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
    !previous.is_empty()
        && convert(previous, from, from).is_none()
        && convert(previous, to, to).is_some()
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
                factory.CreateSpellChecker(&HSTRING::from(locale.as_str())).ok()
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
        cyrillic::verdict(spelled, lang.observation(word), word.chars().count())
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
        // Score right to left so a valid prefix can stay untouched. Require
        // evidence against both the current layout and the next best one.
        let mut best = None;
        let mut override_spelling = false;
        let mut source_score = 0.0;
        let mut letters = 0;
        let mut scores = vec![0.0f32; options.len()];
        let mut texts = vec![String::new(); options.len()];
        for (i, &word) in words.iter().enumerate() {
            let len = word.chars().count();
            let source_word = source.observation(word);
            let frequency = source_word.unwrap_or_default();
            let original = source.score(word) + frequency_bonus(frequency);
            // A final stop or comma is commonly just punctuation.
            let stem = word.trim_end_matches(['.', ',', ';']);
            if stem != word && source.score(stem) >= 8.0 * stem.chars().count() as f32 {
                break;
            }
            source_score += original;
            letters += len;
            let mut weak_prefix = false;
            let mut first = None;
            let mut runner_up = f32::NEG_INFINITY;
            let mut high = f32::NEG_INFINITY;
            for (j, &(layout, target)) in options.iter().enumerate() {
                if !scores[j].is_finite() {
                    continue;
                }
                let Some(mapped) = convert(word, from, layout) else {
                    scores[j] = f32::NEG_INFINITY;
                    continue;
                };
                let target_word = target.observation(&mapped);
                let target_frequency = target_word.unwrap_or_default();
                let shared = matches!((source.lang, target.lang), ("ru", "uk") | ("uk", "ru"));
                // A pause inside an unfinished Cyrillic word is not a boundary.
                if shared && !space && mapped != word {
                    scores[j] = f32::NEG_INFINITY;
                    continue;
                }
                // Three letters provide little evidence from character patterns.
                // Favor a whole token, but retain the normal threshold when
                // a rare reading competes with a plausible abbreviation.
                let lexical_evidence: f32 = if space
                    && len == 3
                    && frequency == 0
                    && strong_word(target_frequency, original)
                {
                    14.0
                } else {
                    0.0
                };
                // In closely related layouts one distinctive key may be all
                // that changes. A real word is stronger evidence than the
                // character score of the other, unattested reading.
                let short = space && (2..=5).contains(&len) && mapped != word;
                let evidence = if short
                    && source.has_observations()
                    && source_word.is_none()
                    && target_word.is_some()
                {
                    if shared && (target_frequency >= 8 || original < 8.0 * len as f32 || len == 3)
                    {
                        22.0
                    } else if !shared && len >= 3 && target_frequency > 0 {
                        10.0
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                let bias = if shared && short && i == 0 {
                    context_bias(context, word, source, target) * 9.0
                } else {
                    0.0
                };
                let mapped_score = target.score(&mapped)
                    + frequency_bonus(target_frequency)
                    + lexical_evidence.max(evidence)
                    + bias;
                let delta = mapped_score - original;
                // Do not extend an edit into an already plausible word.
                let plausible_short = len <= 2 && original >= 8.0 * len as f32;
                if mapped != word && ((len >= 3 && delta < 0.0) || (plausible_short && delta < 5.0))
                {
                    scores[j] = f32::NEG_INFINITY;
                    continue;
                }
                scores[j] += mapped_score;
                if !texts[j].is_empty() || space {
                    texts[j].insert(0, ' ');
                }
                texts[j].insert_str(0, &mapped);
                if scores[j] > high {
                    if Some(target.lang) != first.map(|k: usize| options[k].1.lang) {
                        runner_up = high;
                    }
                    // Short function words can be ambiguous between two strong
                    // words, but never expand left into a more plausible prefix.
                    weak_prefix = i > 0 && delta < 0.0 && mapped != word;
                    first = Some(j);
                    high = scores[j];
                } else if Some(target.lang) != first.map(|k| options[k].1.lang) {
                    runner_up = runner_up.max(scores[j]);
                }
            }
            let Some(j) = first else { break };
            let count = letters as f32;
            // Very frequent conversational tokens can outweigh a rare but
            // valid spelling at the start of a message. Never use that exception
            // after a word in the current layout, even if it predates this run.
            let opening = i == 0 && neutral_or_target_context(context, word, from, options[j].0);
            let chosen = options[j].1;
            let shared = matches!((source.lang, chosen.lang), ("ru", "uk") | ("uk", "ru"));
            let attested = chosen.observation(texts[j].trim_end());
            let target_frequency = attested.unwrap_or_default();
            let supported = space
                && source.has_observations()
                && i == 0
                && source_word.is_none()
                && attested.is_some()
                && (shared || target_frequency >= 5 || original < 18.0);
            if space && i == 0 && letters <= 5 && source_word.is_some() && target_frequency == 0 {
                continue;
            }
            if space
                && i == 0
                && letters <= 3
                && !shared
                && target_frequency < 50
                && options
                    .iter()
                    .any(|(_, p)| p.lang != chosen.lang && p.observation(word).is_some())
            {
                continue;
            }
            if i == 0
                && letters == 3
                && original >= 8.0 * count
                && !opening
                && !(shared && supported)
            {
                // A plausible short word following text in the current layout
                // needs more evidence, even if Windows lacks a spelling pack.
                continue;
            }
            let common_opening =
                opening && frequency == 0 && (3..=5).contains(&letters) && target_frequency >= 500;
            let observed = space
                && i == 0
                && letters == 3
                && frequency == 0
                && strong_word(target_frequency, original);
            // Similar layouts can agree on the text while disagreeing on
            // language. Require a unique leader and agreement from every
            // competing reading within the usual confidence margin.
            let margin = (count * 0.30).max(2.0);
            let same_text = space
                && i == 0
                && letters >= 3
                && (letters >= 4 || target_frequency > 0 || original < 12.0)
                && frequency == 0
                && high > runner_up
                && scores
                    .iter()
                    .enumerate()
                    .all(|(k, score)| high - score >= margin || texts[k] == texts[j]);
            let short_pair =
                supported && letters == 2 && target_frequency >= 50 && original < 10.0 && opening;
            if weak_prefix
                || (i == 0 && ((letters < 3 && !short_pair) || (!space && !common_opening)))
                || high / count < 6.0
                || (letters <= 3
                    && !common_opening
                    && !observed
                    && !supported
                    && high < source_score * 1.80)
                || high - source_score < (count * 1.65).max(10.0)
                || (!same_text && high - runner_up < margin)
            {
                continue;
            }
            if !context.ends_with(&texts[j]) {
                override_spelling = common_opening;
                // Identical readings do not have to compete for the edit.
                // Let preceding words choose the keyboard when the output
                // would be the same in Russian and Ukrainian.
                let mut layout = options[j].0;
                if i == 0 && space && matches!(chosen.lang, "ru" | "uk") {
                    for (k, &(other, alternative)) in options.iter().enumerate() {
                        if texts[k] != texts[j]
                            || !scores[k].is_finite()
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
        // A word of either language is never rewritten into the other one.
        if cyrillic::pair(source.lang, edit.lang) {
            let &(to, target) = options.iter().find(|(_, p)| p.lang == edit.lang)?;
            let readers = [(source.lang, from, source), (target.lang, to, target)];
            for &(old, new) in &changed {
                let allowed = cyrillic::swap_allowed(old, new, edit.lang, |lang, word| {
                    let &(_, layout, profile) = readers.iter().find(|r| r.0 == lang)?;
                    self.known(layout, profile, word)
                });
                if !allowed {
                    return None;
                }
            }
        }
        let vetoed = !override_spelling
            && changed.iter().any(|&(old, _)| {
                (old.chars().count() >= 3 || edit.text.trim_end().chars().count() == 2)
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
    fn only_a_continuous_run_can_be_corrected() {
        let letter = Check {
            id: 1,
            win: 1,
            focus: 2,
            typed: 0,
            space: false,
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
        // A RU<->UK fix keeps the keyboard. Without spelling packs a long word
        // cannot be proven to be a word in neither language, so it stays.
        for (from, typed, expected) in [(ru, "привыт ", "привіт "), (uk, "віход ", "выход ")] {
            let got = s.candidate(typed, from, true).unwrap();
            assert_eq!((got.text.as_str(), got.layout), (expected, from), "{typed}");
            assert!(without_packs.candidate(typed, from, true).is_none(), "{typed}");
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
                if s.candidate(&raw, from, true).is_some() {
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
                        .is_some_and(|e| e.layout == other && e.text.trim() == word)
                    {
                        stat[8] += 1;
                    }
                }
                prefix = raw;
            }
        }
        println!("words, false edits, pauses, false pauses, shared with prefix, right layout, wrong layout, distinct, fixed: {stats:?}");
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
