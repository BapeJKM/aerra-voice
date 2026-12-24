use crate::settings::{Hotkey, HotkeyMode};
use std::collections::BTreeSet;

const ESC: u32 = 0x1b;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Start,
    Stop,
    Press,
    Lock { held: bool },
    Release,
    Toggle,
    Cancel,
    /// Dictation with translation started (push-to-talk press).
    TranslatePress,
    /// Dictation with translation toggled (toggle mode).
    TranslateToggle,
    /// "Translate": replace or popup, decided by the app.
    TranslateText,
    /// "Show translation": popup only.
    ShowTranslation,
    NextLanguage,
    /// Opens the quick-translate window.
    QuickTranslate,
    /// Captions for the program in front, or stop them.
    Captions,
    Prompt(usize),
}

/// The translate-mode bindings next to the dictation hotkey.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Extra {
    Dictate,
    Text,
    Show,
    Next,
    Quick,
    Captions,
    Prompt(usize),
}

fn special_keys() -> &'static [(u32, &'static str, &'static str)] {
    &[
        (0xa0, "shift_l", "Left Shift"),
        (0xa1, "shift_r", "Right Shift"),
        (0xa2, "ctrl_l", "Left Ctrl"),
        (0xa3, "ctrl_r", "Right Ctrl"),
        (0xa4, "alt_l", "Left Alt"),
        (0xa5, "alt_r", "Right Alt"),
        (0x5b, "win_l", "Left Win"),
        (0x5c, "win_r", "Right Win"),
        (0x25, "left", "←"),
        (0x26, "up", "↑"),
        (0x27, "right", "→"),
        (0x28, "down", "↓"),
        (0x20, "space", "Space"),
        (0x14, "caps_lock", "Caps Lock"),
        (0x2d, "insert", "Insert"),
        (0x13, "pause", "Pause"),
    ]
}

fn key_id(code: u32) -> Option<String> {
    if let Some((_, id, _)) = special_keys().iter().find(|(vk, _, _)| *vk == code) {
        return Some((*id).into());
    }
    match code {
        0x70..=0x87 => Some(format!("f{}", code - 0x70 + 1)),
        0x41..=0x5a | 0x30..=0x39 => Some((code as u8 as char).to_ascii_lowercase().to_string()),
        _ => None,
    }
}

fn key_code(id: &str) -> Option<u32> {
    if let Some((vk, _, _)) = special_keys().iter().find(|(_, key, _)| *key == id) {
        return Some(*vk);
    }
    if let [byte @ (b'a'..=b'z' | b'0'..=b'9')] = id.as_bytes() {
        return Some(u32::from(byte.to_ascii_uppercase()));
    }
    let number = id.strip_prefix('f')?.parse::<u32>().ok()?;
    (1..=24).contains(&number).then(|| 0x70 + number - 1)
}

pub fn label(hotkey: &Hotkey) -> String {
    key_labels(&hotkey.keys)
}

fn key_labels(keys: &[String]) -> String {
    keys.iter()
        .map(|id| {
            #[cfg(target_os = "macos")]
            match id.as_str() {
                "alt_l" => return "Left Option".to_owned(),
                "alt_r" => return "Right Option".to_owned(),
                "win_l" => return "Left Command".to_owned(),
                "win_r" => return "Right Command".to_owned(),
                _ => {}
            }
            special_keys()
                .iter()
                .find(|(_, key, _)| *key == id)
                .map_or_else(|| id.to_uppercase(), |(_, _, label)| (*label).into())
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

#[derive(Default)]
struct Decision {
    suppress: bool,
    mask_menu: bool,
    action: Option<Action>,
}

struct KeyState {
    mode: HotkeyMode,
    target: BTreeSet<u32>,
    lock_key: Option<u32>,
    down: BTreeSet<u32>,
    suppressed: BTreeSet<u32>,
    blocked_until_release: bool,
}

fn modifier(vk: &u32) -> bool {
    matches!(*vk, 0xa0..=0xa5 | 0x5b | 0x5c)
}

impl KeyState {
    fn new(hotkey: &Hotkey) -> Self {
        Self {
            mode: hotkey.mode,
            lock_key: key_code(&hotkey.lock_key),
            target: hotkey.keys.iter().filter_map(|id| key_code(id)).collect(),
            down: BTreeSet::new(),
            suppressed: BTreeSet::new(),
            blocked_until_release: false,
        }
    }

    // Only modifiers forwarded before the last combo key need releasing in the target.
    // The physical key set must keep tracking PTT until the real release.
    #[cfg(any(windows, test))]
    fn forwarded_modifiers(&self) -> Vec<u32> {
        self.target
            .intersection(&self.down)
            .copied()
            .filter(|vk| matches!(vk, 0xa0..=0xa5 | 0x5b | 0x5c) && !self.suppressed.contains(vk))
            .collect()
    }

    fn satisfied(&self) -> bool {
        !self.target.is_empty() && self.target.is_subset(&self.down)
    }

    fn event(&mut self, code: u32, down: bool) -> Decision {
        let before = self.satisfied();
        let mut decision = Decision::default();
        if down {
            let first = self.down.insert(code);
            if code == ESC && first {
                self.blocked_until_release = before;
                decision.action = Some(Action::Cancel);
                return decision;
            }
            if first && !before && self.satisfied() && !self.blocked_until_release {
                // A shortcut with a regular key must start on that key, never when
                // a modifier joins a paste or a letter that is already down.
                if (modifier(&code) && !self.target.iter().all(modifier))
                    || self.down.difference(&self.target).any(|&vk| vk != ESC)
                {
                    self.blocked_until_release = true;
                    return decision;
                }
                self.suppressed.insert(code);
                decision.mask_menu = self.target.iter().any(|key| {
                    *key != code
                        && !self.suppressed.contains(key)
                        && matches!(key, 0x5b | 0x5c | 0xa4 | 0xa5)
                });
                decision.action = Some(match self.mode {
                    HotkeyMode::Ptt => Action::Press,
                    HotkeyMode::Toggle => Action::Toggle,
                });
            }
            decision.suppress = self.suppressed.contains(&code);
        } else {
            self.down.remove(&code);
            decision.suppress = self.suppressed.remove(&code);
            if before && !self.satisfied() {
                if self.mode == HotkeyMode::Ptt && !self.blocked_until_release {
                    decision.action = Some(Action::Release);
                }
                self.blocked_until_release = false;
            }
        }
        decision
    }
}

/// Every modifier a shortcut can start with, in the order `Watch` counts them.
#[cfg(any(windows, test))]
const MODIFIERS: [u32; 8] = [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0x5b, 0x5c];

/// Notices that the keyboard hook receives nothing any more. Windows says nothing when that
/// happens: a program that hooked the keyboard later can keep the keys to itself, and Windows
/// itself drops a hook that answered too late. A modifier that Windows reports as held while the
/// hook never got its press is the proof.
#[cfg(any(windows, test))]
#[derive(Default)]
pub struct Watch {
    /// Presses the hook had counted when the key was last up, one poll late: Windows marks a key
    /// as held only after the hook has answered.
    base: [u32; 8],
    last: [u32; 8],
    reported: [bool; 8],
}

#[cfg(any(windows, test))]
impl Watch {
    /// True once per press that the hook missed.
    fn missed(&mut self, seen: [u32; 8], held: [bool; 8]) -> bool {
        let mut missed = false;
        for i in 0..MODIFIERS.len() {
            if !held[i] {
                self.base[i] = self.last[i];
                self.reported[i] = false;
            } else if seen[i] == self.base[i] && !self.reported[i] {
                self.reported[i] = true;
                missed = true;
            }
            self.last[i] = seen[i];
        }
        missed
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod platform_hook {
    use super::*;
    use std::sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    };
    #[cfg(windows)]
    use std::{cell::RefCell, ptr::null_mut, sync::atomic::AtomicU32};
    use std::{io, sync::mpsc, thread};
    #[cfg(test)]
    const UP_ARROW: u32 = 0x26;
    #[cfg(windows)]
    use windows_sys::Win32::{
        Foundation::{LPARAM, LRESULT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetKeyboardLayout, SendInput, VkKeyScanExW, INPUT, INPUT_KEYBOARD, KEYBDINPUT,
                KEYEVENTF_KEYUP,
            },
            WindowsAndMessaging::{
                CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
                UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, PM_NOREMOVE,
                WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
            },
        },
    };

    #[cfg(windows)]
    const CONTROL_MESSAGE: u32 = WM_APP + 1;
    /// Presses of each of `MODIFIERS` that reached the hook.
    #[cfg(windows)]
    static SEEN: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];
    /// The live hook, so that a test can take it away the way Windows does.
    #[cfg(all(windows, test))]
    static NATIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    #[derive(Debug, PartialEq)]
    pub enum Captured {
        Preview(String),
        Finished(Vec<String>),
        Cancelled,
    }

    enum Control {
        Configure(Hotkey),
        ConfigureTranslate(crate::settings::Translate),
        #[cfg(windows)]
        BeginTyping,
        #[cfg(windows)]
        Reinstall,
        Capture(u64, mpsc::Sender<Captured>),
        Input(u64, u32, bool),
        Cancel(u64),
        CancelCapture,
    }

    struct ActiveCapture {
        ticket: u64,
        reply: mpsc::Sender<Captured>,
        keys: Vec<(u32, String)>,
        releasing: bool,
        forwarded: BTreeSet<u32>,
    }

    struct HookState {
        lock_available: Arc<AtomicU8>,
        keys: KeyState,
        actions: mpsc::Sender<Action>,
        latest: u64,
        capture: Option<ActiveCapture>,
        captured_down: BTreeSet<u32>,
        translate: Vec<(Extra, KeyState)>,
    }

    #[cfg(windows)]
    thread_local! {
        static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
        /// Right Alt went down as AltGr: its key-up must pass through too.
        static ALTGR_DOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Right Alt is held: the pass-through decision is made once, on the first down, so the
        /// hook state never sees half a press when focus moves during auto-repeat.
        static RALT_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Keyboard layout (HKL) -> whether it types characters with AltGr. Layouts rarely change.
        static ALTGR_LAYOUTS: RefCell<std::collections::HashMap<usize, bool>> = RefCell::new(std::collections::HashMap::new());
    }

    #[cfg(any(windows, test))]
    const VK_RMENU: u32 = 0xa5;

    /// True when the focused window's layout uses Right Alt as AltGr (German @, Polish ą, French €).
    /// Then Right Alt is never a hotkey there: swallowing it would break those characters.
    #[cfg(windows)]
    fn altgr_layout_active() -> bool {
        let layout = unsafe {
            let window = GetForegroundWindow();
            let thread = GetWindowThreadProcessId(window, null_mut());
            GetKeyboardLayout(thread)
        } as usize;
        ALTGR_LAYOUTS.with_borrow_mut(|cache| {
            *cache.entry(layout).or_insert_with(|| {
                "@€\\{}[]|~#ąęłśćńźżčřšžőűßäöü".chars().any(|ch| {
                    let mut buf = [0u16; 2];
                    ch.encode_utf16(&mut buf).iter().any(|&unit| {
                        let scan = unsafe { VkKeyScanExW(unit, layout as _) };
                        // High byte: 2 = Ctrl, 4 = Alt; both together is AltGr.
                        scan != -1 && (scan >> 8) & 6 == 6
                    })
                })
            })
        })
    }

    #[cfg(windows)]
    pub struct Hook {
        lock_available: Arc<AtomicU8>,
        thread_id: u32,
        tx: mpsc::Sender<Control>,
    }

    #[cfg(windows)]
    impl Hook {
        pub fn spawn(config: Hotkey, actions: mpsc::Sender<Action>) -> io::Result<Self> {
            let (tx, rx) = mpsc::channel();
            let (ready, result) = mpsc::sync_channel(1);
            let lock_available = Arc::new(AtomicU8::new(0));
            let available = Arc::clone(&lock_available);
            thread::spawn(move || {
                HOOK.with_borrow_mut(|hook| {
                    *hook = Some(HookState {
                        lock_available: available,
                        keys: KeyState::new(&config),
                        actions,
                        latest: 0,
                        capture: None,
                        captured_down: BTreeSet::new(),
                        translate: Vec::new(),
                    });
                });
                // This thread owns the Windows message queue and the hook for its entire life.
                unsafe {
                    let mut msg = MSG::default();
                    PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                    let mut native = SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(callback),
                        GetModuleHandleW(null_mut()),
                        0,
                    );
                    if native.is_null() {
                        let _ = ready.send(Err(io::Error::last_os_error()));
                        return;
                    }
                    #[cfg(test)]
                    NATIVE.store(native as usize, Ordering::Release);
                    #[cfg(feature = "desktop")]
                    let mouse = SetWindowsHookExW(
                        windows_sys::Win32::UI::WindowsAndMessaging::WH_MOUSE_LL,
                        Some(cancel_on_click), GetModuleHandleW(null_mut()), 0,
                    );
                    #[cfg(feature = "desktop")]
                    crate::desktop::navigation::available(!mouse.is_null());
                    let _ = ready.send(Ok(GetCurrentThreadId()));
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        if msg.message == CONTROL_MESSAGE {
                            for command in rx.try_iter() {
                                #[cfg(feature = "desktop")]
                                if let Control::ConfigureTranslate(settings) = &command {
                                    // Without click cancellation a delayed correction could edit
                                    // an unrelated line after the user moved the caret.
                                    crate::desktop::layout::configure(settings.layout_fix && !mouse.is_null());
                                }
                                if matches!(command, Control::Reinstall) {
                                    // The new hook goes in first: it stands ahead of every other
                                    // program, and a refusal leaves the old one in place.
                                    let fresh = SetWindowsHookExW(
                                        WH_KEYBOARD_LL,
                                        Some(callback),
                                        GetModuleHandleW(null_mut()),
                                        0,
                                    );
                                    if !fresh.is_null() {
                                        UnhookWindowsHookEx(native);
                                        native = fresh;
                                        if (GetAsyncKeyState(VK_RMENU as i32) as u16) & 0x8000 == 0 {
                                            RALT_HELD.set(false);
                                            ALTGR_DOWN.set(false);
                                        }
                                        #[cfg(test)]
                                        NATIVE.store(native as usize, Ordering::Release);
                                        HOOK.with_borrow_mut(|state| {
                                            if let Some(state) = state {
                                                state.resync(|vk| (GetAsyncKeyState(vk as i32) as u16) & 0x8000 != 0);
                                            }
                                        });
                                    }
                                    continue;
                                }
                                if matches!(command, Control::BeginTyping) {
                                    let modifiers = HOOK.with_borrow(|slot| {
                                        slot.as_ref()
                                            .filter(|s| s.capture.is_none() && s.keys.satisfied() && !s.keys.blocked_until_release)
                                            .map(|s| s.keys.forwarded_modifiers())
                                            .unwrap_or_default()
                                    });
                                    for vk in modifiers {
                                        let mut up = INPUT::default();
                                        up.r#type = INPUT_KEYBOARD;
                                        up.Anonymous.ki = KEYBDINPUT {
                                            wVk: vk as u16,
                                            dwFlags: KEYEVENTF_KEYUP,
                                            ..Default::default()
                                        };
                                        SendInput(1, &up, std::mem::size_of::<INPUT>() as i32);
                                    }
                                    continue;
                                }
                                HOOK.with_borrow_mut(|state| {
                                    if let Some(state) = state {
                                        state.control(command);
                                    }
                                });
                            }
                        }
                    }
                    #[cfg(feature = "desktop")]
                    crate::desktop::navigation::available(false);
                    #[cfg(feature = "desktop")]
                    if !mouse.is_null() {
                        UnhookWindowsHookEx(mouse);
                    }
                    UnhookWindowsHookEx(native);
                }
            });
            let thread_id = result
                .recv()
                .map_err(|_| io::Error::other("Hook thread stopped"))??;
            Ok(Self {
                thread_id,
                tx,
                lock_available,
            })
        }

        pub fn set_lock_available(&self, available: bool, locked: bool) {
            self.lock_available.store(
                if !available {
                    0
                } else if locked {
                    2
                } else {
                    1
                },
                Ordering::Release,
            );
        }

        fn control(&self, command: Control) -> Result<(), &'static str> {
            self.tx.send(command).map_err(|_| "hotkey_unavailable")?;
            if unsafe { PostThreadMessageW(self.thread_id, CONTROL_MESSAGE, 0, 0) } == 0 {
                return Err("hotkey_unavailable");
            }
            Ok(())
        }

        pub fn begin_typing(&self) {
            let _ = self.control(Control::BeginTyping);
        }

        /// Hooks the keyboard again when the hook missed a modifier that is held right now. The
        /// shortcut being pressed still works: its last key finds the modifiers by their state.
        pub fn revive(&self, watch: &mut Watch) -> bool {
            // The keys first: a key that is held by now was counted before the counts are read.
            let held = MODIFIERS.map(|vk| unsafe { (GetAsyncKeyState(vk as i32) as u16) & 0x8000 != 0 });
            let seen = std::array::from_fn(|i| SEEN[i].load(Ordering::Acquire));
            watch.missed(seen, held) && self.control(Control::Reinstall).is_ok()
        }

        pub fn configure(&self, hotkey: Hotkey) -> Result<(), &'static str> {
            self.control(Control::Configure(hotkey))
        }

        pub fn configure_translate(
            &self,
            translate: &crate::settings::Translate,
        ) -> Result<(), &'static str> {
            self.control(Control::ConfigureTranslate(translate.clone()))
        }

        pub fn capture(&self, ticket: u64) -> Result<mpsc::Receiver<Captured>, &'static str> {
            let (reply, result) = mpsc::channel();
            self.control(Control::Capture(ticket, reply))?;
            Ok(result)
        }

        pub fn capture_key(&self, ticket: u64, id: &str, down: bool) -> Result<(), &'static str> {
            let code = key_code(id).ok_or("invalid_setting")?;
            self.control(Control::Input(ticket, code, down))
        }

        pub fn cancel_capture(&self, ticket: u64) -> Result<(), &'static str> {
            self.control(Control::Cancel(ticket))
        }
    }

    #[cfg(windows)]
    impl Drop for Hook {
        fn drop(&mut self) {
            unsafe {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
            }
        }
    }

    #[cfg(target_os = "macos")]
    include!("mac/hotkey.rs");
    impl HookState {
        /// Rebuild the translate bindings. Keys already held stay blocked until released.
        fn set_translate(&mut self, t: &crate::settings::Translate) {
            let mut old = std::mem::take(&mut self.translate);
            // Keys we swallowed on the way down must also be swallowed on the way up.
            let held: BTreeSet<u32> = old.iter().flat_map(|(_, k)| k.suppressed.iter().copied()).collect();
            let down = self.keys.down.clone();
            let mut combo = |extra: Extra, mode, keys: &[String]| {
                let fresh = KeyState::new(&Hotkey {
                    mode,
                    keys: keys.to_vec(),
                    lock_key: String::new(),
                });
                // An unchanged binding keeps its state (Ctrl+Alt+L rebuilds while L is down).
                if let Some(i) = old
                    .iter()
                    .position(|(e, k)| *e == extra && k.target == fresh.target && k.mode == fresh.mode)
                {
                    return old.remove(i).1;
                }
                let mut state = fresh;
                state.down = down.clone();
                state.suppressed = held.intersection(&down).copied().collect();
                state.blocked_until_release = state.satisfied();
                state
            };
            let mut list = Vec::new();
            if let Some(h) = &t.dictate_hotkey {
                list.push((Extra::Dictate, combo(Extra::Dictate, h.mode, &h.keys)));
            }
            for (index, prompt) in t.prompts.iter().enumerate() {
                if let Some(keys) = &prompt.keys {
                    let extra = Extra::Prompt(index);
                    list.push((extra, combo(extra, HotkeyMode::Toggle, keys)));
                }
            }
            for (extra, keys) in [
                (Extra::Text, &t.text_keys),
                (Extra::Show, &t.show_keys),
                (Extra::Next, &t.next_keys),
                (Extra::Quick, &t.quick_keys),
                (Extra::Captions, &t.caption_keys),
            ] {
                if let Some(keys) = keys {
                    // Toggle mode fires once per full press and never on release.
                    list.push((extra, combo(extra, HotkeyMode::Toggle, keys)));
                }
            }
            // A held push-to-talk translate dictation whose binding went away must still stop.
            if old.iter().any(|(e, k)| *e == Extra::Dictate && k.mode == HotkeyMode::Ptt && k.satisfied() && !k.blocked_until_release) {
                let _ = self.actions.send(Action::Release);
            }
            self.translate = list;
        }

        fn control(&mut self, command: Control) {
            match command {
                Control::ConfigureTranslate(t) => self.set_translate(&t),
                #[cfg(windows)]
                Control::BeginTyping | Control::Reinstall => unreachable!("handled outside the hook borrow"),
                Control::Configure(config) => {
                    if self.keys.mode == HotkeyMode::Ptt && self.keys.satisfied() {
                        let _ = self.actions.send(Action::Cancel);
                    }
                    let mut keys = KeyState::new(&config);
                    keys.down = std::mem::take(&mut self.keys.down);
                    keys.suppressed = std::mem::take(&mut self.keys.suppressed);
                    keys.blocked_until_release = keys.satisfied();
                    self.keys = keys;
                }
                Control::Capture(ticket, reply) => {
                    if ticket <= self.latest {
                        let _ = reply.send(Captured::Cancelled);
                        return;
                    }
                    self.latest = ticket;
                    if self.keys.mode == HotkeyMode::Ptt && self.keys.satisfied() {
                        let _ = self.actions.send(Action::Cancel);
                    }
                    self.control(Control::CancelCapture);
                    let _ = reply.send(Captured::Preview(String::new()));
                    self.capture = Some(ActiveCapture {
                        ticket,
                        reply,
                        keys: Vec::with_capacity(3),
                        releasing: false,
                        forwarded: BTreeSet::new(),
                    });
                }
                Control::Cancel(ticket) => {
                    self.latest = self.latest.max(ticket);
                    if self.capture.as_ref().is_some_and(|c| c.ticket == ticket) {
                        self.control(Control::CancelCapture);
                    }
                }
                Control::Input(ticket, code, down) => {
                    if let Some(capture) = self.capture.as_mut().filter(|c| c.ticket == ticket) {
                        if down && !self.captured_down.contains(&code) {
                            capture.forwarded.insert(code);
                        }
                        self.event(code, down);
                    }
                }
                Control::CancelCapture => {
                    if let Some(capture) = self.capture.take() {
                        for code in capture.forwarded {
                            self.captured_down.remove(&code);
                            self.keys.down.remove(&code);
                        }
                        self.keys.blocked_until_release = self.keys.satisfied();
                        let _ = capture.reply.send(Captured::Cancelled);
                    }
                }
            }
        }

        /// After a time without key events: let go of the keys that are up and take over the
        /// modifiers that are held. A push-to-talk dictation is never ended here: its keys are
        /// swallowed, so Windows cannot tell whether they are still held, and the next release of
        /// the shortcut stops it.
        #[cfg(any(windows, test))]
        fn resync(&mut self, is_down: impl Fn(u32) -> bool) {
            if self.capture.is_some() {
                return;
            }
            let mut keep = self.captured_down.clone();
            let mut known = BTreeSet::new();
            for state in std::iter::once(&self.keys).chain(self.translate.iter().map(|(_, k)| k)) {
                known.extend(state.down.iter().chain(&state.suppressed).copied());
                if !state.satisfied() || state.blocked_until_release {
                    continue;
                }
                if state.mode == HotkeyMode::Ptt {
                    keep.extend(&state.target);
                } else if state.target.iter().any(modifier)
                    && state.target.iter().filter(|vk| modifier(vk)).all(|vk| state.suppressed.contains(vk) || is_down(*vk))
                {
                    keep.extend(&state.suppressed);
                }
            }
            for code in known.into_iter().filter(|code| !keep.contains(code) && !is_down(*code)) {
                self.event(code, false);
            }
            for state in std::iter::once(&mut self.keys).chain(self.translate.iter_mut().map(|(_, k)| k)) {
                let before = state.satisfied();
                state.down.extend(MODIFIERS.into_iter().filter(|&vk| is_down(vk)));
                state.blocked_until_release |= !before && state.satisfied();
            }
        }

        /// Forget keys whose release the hook never saw. Windows can drop a key-up for a low-level
        /// hook (an elevated window had focus, or the hook ran late), and a "held" Ctrl that is up
        /// turns Shift+T into Ctrl+Shift+T. Before each new press every remembered key is checked
        /// against the real keyboard state and released here if it is up. Keys this hook
        /// swallowed never reach that state, and keys of a combo that is in use stay as they are
        /// (typing may have released a forwarded modifier on purpose).
        #[cfg(any(windows, test))]
        fn release_stale(&mut self, current: u32, is_down: impl Fn(u32) -> bool) {
            if self.capture.is_some() {
                return;
            }
            let mut keep: BTreeSet<u32> = self.captured_down.clone();
            keep.insert(current);
            for state in std::iter::once(&self.keys).chain(self.translate.iter().map(|(_, k)| k)) {
                keep.extend(state.suppressed.iter().copied());
            }
            // Only BeginTyping for primary dictation can synthesize modifier
            // releases. A quick-window toggle must never keep Shift alive for V.
            if self.keys.mode == HotkeyMode::Ptt && self.keys.satisfied() && !self.keys.blocked_until_release {
                keep.extend(self.keys.forwarded_modifiers());
            }
            let stale: Vec<u32> = self
                .keys
                .down
                .iter()
                .chain(self.translate.iter().flat_map(|(_, k)| k.down.iter()))
                .copied()
                .filter(|code| !keep.contains(code))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .filter(|&code| !is_down(code))
                .collect();
            for code in stale {
                self.event(code, false);
            }

            // Swallowed keys have no Windows down state. Once the modifiers have
            // gone up, a fresh chord must not inherit a missed trigger release.
            // Keep suppression for a late up, and never re-arm during auto-repeat.
            if modifier(&current) {
                if !self.keys.down.contains(&current) {
                    let expired: BTreeSet<_> = std::iter::once(&self.keys)
                        .chain(self.translate.iter().map(|(_, keys)| keys))
                        .filter(|keys| keys.target.contains(&current))
                        .flat_map(|keys| keys.suppressed.intersection(&keys.target))
                        .filter(|vk| !modifier(vk))
                        .copied()
                        .collect();
                    if !expired.is_empty() {
                        for keys in std::iter::once(&mut self.keys)
                            .chain(self.translate.iter_mut().map(|(_, keys)| keys))
                        {
                            keys.down.retain(|key| !expired.contains(key));
                        }
                    }
                }
                return;
            }

            // The AltGr path deliberately bypasses the hook, including its
            // synthetic Ctrl. Never reconstruct those as shortcut modifiers.
            #[cfg(windows)]
            if ALTGR_DOWN.get() {
                return;
            }
            // Reconcile missing modifier downs for the current trigger only.
            // Include extra modifiers so a different chord cannot match.
            for keys in std::iter::once(&mut self.keys)
                .chain(self.translate.iter_mut().map(|(_, keys)| keys))
            {
                if keys.target.contains(&current) && !keys.down.contains(&current) {
                    for vk in (0xa0..=0xa5).chain([0x5b, 0x5c]) {
                        if !keys.down.contains(&vk) && !keep.contains(&vk) && is_down(vk) {
                            keys.down.insert(vk);
                        }
                    }
                }
            }
        }

        fn event(&mut self, key: u32, down: bool) -> Decision {
            let capture_suppressed = if down {
                self.captured_down.contains(&key)
            } else {
                self.captured_down.remove(&key)
            };
            if let Some(capture) = &mut self.capture {
                if down {
                    self.keys.down.insert(key);
                } else {
                    self.keys.down.remove(&key);
                }
                // A combo held during capture never started a recording.
                self.keys.blocked_until_release = self.keys.satisfied();
                if down && key == ESC {
                    self.captured_down.insert(key);
                    self.control(Control::CancelCapture);
                    return Decision {
                        suppress: true,
                        ..Decision::default()
                    };
                }
                // Capture tracks its own presses. A missed key-up in normal mode
                // must not make the next real press invisible to the picker.
                if !down && capture_suppressed {
                    capture.releasing = true;
                    capture.forwarded.remove(&key);
                }
                if down && !capture_suppressed {
                    if let Some(id) = key_id(key) {
                        self.captured_down.insert(key);
                        if !capture.keys.iter().any(|(vk, _)| *vk == key) {
                            if capture.releasing || capture.keys.len() == 3 {
                                self.control(Control::CancelCapture);
                            } else {
                                capture.keys.push((key, id));
                                let keys: Vec<_> =
                                    capture.keys.iter().map(|(_, id)| id.clone()).collect();
                                let _ = capture.reply.send(Captured::Preview(key_labels(&keys)));
                            }
                        }
                        return Decision {
                            suppress: true,
                            ..Decision::default()
                        };
                    }
                }
                if !down
                    && capture_suppressed
                    && !capture.keys.is_empty()
                    && capture
                        .keys
                        .iter()
                        .all(|(vk, _)| !self.captured_down.contains(vk))
                {
                    if let Some(capture) = self.capture.take() {
                        let keys = capture.keys.into_iter().map(|(_, id)| id).collect();
                        let _ = capture.reply.send(Captured::Finished(keys));
                    }
                }
                let previous = !down && self.keys.suppressed.remove(&key);
                return Decision {
                    suppress: capture_suppressed || previous,
                    ..Decision::default()
                };
            }
            // A captured modifier can still be held when a new combo starts.
            // Process its release even though Windows must not see it.
            let held = (self.keys.satisfied() && !self.keys.blocked_until_release)
                || self
                    .translate
                    .iter()
                    .any(|(extra, keys)| *extra == Extra::Dictate && keys.satisfied() && !keys.blocked_until_release);
            let available = self.lock_available.load(Ordering::Acquire);
            let lock_press = down
                && Some(key) == self.keys.lock_key
                && self.keys.mode == HotkeyMode::Ptt
                && !self.keys.blocked_until_release
                && !self.keys.down.contains(&key)
                && (available == 2 || (available == 1 && held));
            if lock_press {
                self.keys.suppressed.insert(key);
            }
            let mut decision = self.keys.event(key, down);
            if lock_press {
                decision.action = Some(Action::Lock { held });
            }
            decision.suppress |= capture_suppressed;
            if let Some(action) = decision.action {
                let _ = self.actions.send(action);
            }
            // Esc belongs to the dictation state above: one Cancel, never one per binding.
            if key != ESC && !lock_press {
                for (extra, keys) in &mut self.translate {
                    let d = keys.event(key, down);
                    decision.suppress |= d.suppress;
                    decision.mask_menu |= d.mask_menu;
                    let action = match (*extra, d.action) {
                        (Extra::Dictate, Some(Action::Press)) => Some(Action::TranslatePress),
                        (Extra::Dictate, Some(Action::Toggle)) => Some(Action::TranslateToggle),
                        (Extra::Dictate, Some(Action::Release)) => Some(Action::Release),
                        (Extra::Prompt(index), Some(Action::Toggle)) => Some(Action::Prompt(index)),
                        (Extra::Text, Some(Action::Toggle)) => Some(Action::TranslateText),
                        (Extra::Show, Some(Action::Toggle)) => Some(Action::ShowTranslation),
                        (Extra::Next, Some(Action::Toggle)) => Some(Action::NextLanguage),
                        (Extra::Quick, Some(Action::Toggle)) => Some(Action::QuickTranslate),
                        (Extra::Captions, Some(Action::Toggle)) => Some(Action::Captions),
                        _ => None,
                    };
                    if let Some(action) = action {
                        let _ = self.actions.send(action);
                    }
                }
            }
            decision
        }
    }

    /// The Ctrl+Alt layout these hook tests were written for, independent of the shipped defaults.
    #[cfg(test)]
    fn legacy_translate() -> crate::settings::Translate {
        let keys = |k: &[&str]| Some(k.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        crate::settings::Translate {
            dictate_hotkey: Some(crate::settings::DictateHotkey { mode: HotkeyMode::Ptt, keys: vec!["alt_r".into()] }),
            text_keys: keys(&["ctrl_l", "alt_l", "t"]),
            show_keys: keys(&["ctrl_l", "alt_l", "y"]),
            next_keys: keys(&["ctrl_l", "alt_l", "l"]),
            quick_keys: keys(&["ctrl_l", "alt_l", "space"]),
            ..crate::settings::Translate::default()
        }
    }

    #[cfg(test)]
    fn translate_hook() -> (HookState, mpsc::Receiver<Action>) {
        let (actions, events) = mpsc::channel();
        let mut hook = HookState {
            lock_available: Arc::default(),
            keys: KeyState::new(&Hotkey {
                lock_key: "up".into(),
                mode: HotkeyMode::Ptt,
                keys: vec!["ctrl_r".into()],
            }),
            actions,
            latest: 0,
            capture: None,
            captured_down: BTreeSet::new(),
            translate: Vec::new(),
        };
        hook.set_translate(&legacy_translate());
        (hook, events)
    }

    #[test]
    fn windows_layout_shortcuts_pass_after_quick_translate() {
        let (mut hook, events) = translate_hook();
        hook.keys = KeyState::new(&Hotkey {
            lock_key: "space".into(),
            mode: HotkeyMode::Ptt,
            keys: vec!["ctrl_l".into(), "win_l".into()],
        });
        let mut t = crate::settings::Translate::default();
        t.quick_keys = Some(vec!["ctrl_l".into(), "shift_l".into(), "t".into()]);
        hook.set_translate(&t);
        for release in [[0xa0, 0xa2], [0xa2, 0xa0]] {
            for key in [0xa2, 0xa0, 0x54] {
                assert_eq!(hook.event(key, true).suppress, key == 0x54);
            }
            assert!(hook.event(0x54, false).suppress);
            for key in release {
                assert!(!hook.event(key, false).suppress);
            }
            assert_eq!(events.try_recv(), Ok(Action::QuickTranslate));
            for (a, b) in [(0xa4, 0xa0), (0xa0, 0xa4), (0xa4, 0xa1), (0x5b, 0x20), (0xa2, 0xa0)] {
                for (key, down) in [(a,true), (b,true), (a,false), (b,false)] {
                    let d = hook.event(key, down);
                    assert!(!d.suppress && !d.mask_menu);
                }
            }
            assert!(events.try_iter().next().is_none());
        }
    }

    #[test]
    fn caption_key_fires_once_per_press_and_only_for_its_own_chord() {
        let (mut hook, events) = translate_hook();
        let mut t = legacy_translate();
        t.caption_keys = Some(vec!["ctrl_l".into(), "shift_l".into(), "1".into()]);
        hook.set_translate(&t);
        let (ctrl, shift, one) = (0xa2, 0xa0, 0x31);
        for _ in 0..2 {
            for key in [ctrl, shift] { assert!(!hook.event(key, true).suppress); }
            // Auto-repeat is swallowed and starts nothing.
            for _ in 0..3 { assert!(hook.event(one, true).suppress); }
            for key in [one, shift, ctrl] { hook.event(key, false); }
            assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::Captions]);
        }
        // Ctrl+1 switches a browser tab.
        hook.event(ctrl, true);
        assert!(!hook.event(one, true).suppress);
        hook.event(one, false);
        t.caption_keys = None;
        hook.set_translate(&t);
        hook.event(shift, true);
        assert!(!hook.event(one, true).suppress);
        assert!(events.try_iter().next().is_none());
    }

    #[test]
    fn hooking_again_never_cuts_a_dictation_that_is_still_held() {
        let (mut hook, events) = translate_hook();
        hook.keys = KeyState::new(&Hotkey {
            lock_key: "space".into(),
            mode: HotkeyMode::Ptt,
            keys: vec!["alt_l".into(), "e".into()],
        });
        let (alt, e, shift) = (0xa4, 0x45, 0xa0);
        hook.event(alt, true);
        hook.event(e, true);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::Press]);
        // E is swallowed and typing let go of Alt, so Windows reports only Shift.
        hook.resync(|vk| vk == shift);
        assert!(events.try_iter().next().is_none());
        hook.event(e, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::Release]);
        hook.event(alt, false);
        hook.event(shift, false);
        // A dictation whose release was lost stops with the next release of the shortcut.
        hook.event(alt, true);
        hook.event(e, true);
        hook.resync(|_| false);
        hook.release_stale(alt, |_| false);
        hook.event(alt, true);
        hook.release_stale(e, |vk| vk == alt);
        hook.event(e, true);
        hook.event(e, false);
        hook.event(alt, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::Press, Action::Release]);
    }

    #[test]
    fn a_shortcut_pressed_while_the_keyboard_is_hooked_again_still_fires() {
        let (ctrl, win, shift, t) = (0xa2, 0x5b, 0xa0, 0x54);
        let (mut hook, events) = translate_hook();
        hook.keys = KeyState::new(&Hotkey {
            lock_key: "space".into(),
            mode: HotkeyMode::Ptt,
            keys: vec!["ctrl_l".into(), "win_l".into()],
        });
        let mut translate = legacy_translate();
        translate.quick_keys = Some(vec!["ctrl_l".into(), "shift_l".into(), "t".into()]);
        hook.set_translate(&translate);
        // Ctrl was missed, the rest arrives: modifiers only, then with a letter.
        hook.resync(|vk| vk == ctrl);
        hook.release_stale(win, |vk| vk == ctrl);
        hook.event(win, true);
        hook.event(win, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::Press, Action::Release]);
        hook.event(shift, true);
        hook.event(t, true);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::QuickTranslate]);
        // T is still held and swallowed: its auto-repeat must not open the window again.
        hook.resync(|vk| vk == ctrl || vk == shift);
        assert!(hook.event(t, true).suppress);
        assert!(events.try_iter().next().is_none());
        // All releases were lost: the next chord counts as a first one.
        hook.resync(|_| false);
        for key in [ctrl, shift, t] {
            hook.event(key, true);
        }
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::QuickTranslate]);
    }

    /// Presses Right Ctrl on the real desktop, which does nothing by itself.
    #[cfg(windows)]
    #[test]
    #[ignore = "hooks the real keyboard"]
    fn a_hook_that_windows_took_away_comes_back_with_the_next_modifier() {
        let press = |flags| unsafe {
            let mut key = INPUT { r#type: INPUT_KEYBOARD, ..Default::default() };
            key.Anonymous.ki = KEYBDINPUT { wVk: 0xa3, dwFlags: flags, ..Default::default() };
            SendInput(1, &key, std::mem::size_of::<INPUT>() as i32);
            thread::sleep(std::time::Duration::from_millis(40));
        };
        let seen = || SEEN[3].load(Ordering::Acquire);
        let (actions, _events) = mpsc::channel();
        let hook = Hook::spawn(
            Hotkey { mode: HotkeyMode::Ptt, keys: vec!["alt_l".into(), "e".into()], lock_key: "space".into() },
            actions,
        )
        .unwrap();
        let mut watch = Watch::default();
        let tap = |watch: &mut Watch| {
            let before = seen();
            press(0);
            let revived = hook.revive(watch);
            press(KEYEVENTF_KEYUP);
            for _ in 0..2 {
                assert!(!hook.revive(watch));
            }
            (seen() - before, revived)
        };
        assert_eq!(tap(&mut watch), (1, false));
        assert_ne!(unsafe { UnhookWindowsHookEx(NATIVE.load(Ordering::Acquire) as _) }, 0);
        assert_eq!(tap(&mut watch), (0, true));
        assert_eq!(tap(&mut watch), (1, false));
    }

    #[test]
    fn quick_opens_on_first_press_after_a_lost_trigger_release() {
        let (mut hook, events) = translate_hook();
        let mut t = legacy_translate();
        t.quick_keys = Some(vec!["ctrl_l".into(), "shift_l".into(), "t".into()]);
        hook.set_translate(&t);
        let (ctrl, shift, key) = (0xa2, 0xa0, 0x54);
        for round in 0..3 {
            if round != 1 {
                hook.release_stale(ctrl, |_| false);
                hook.event(ctrl, true);
            }
            hook.release_stale(shift, |k| k == ctrl);
            hook.event(shift, true);
            for _ in 0..3 {
                hook.release_stale(key, |k| k == ctrl || k == shift);
                assert!(hook.event(key, true).suppress);
            }
            assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::QuickTranslate]);
            // T-up was missed. Retry with Ctrl held, then with both released.
            hook.event(shift, false);
            if round != 0 {
                hook.event(ctrl, false);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn altgr_and_extra_modifiers_do_not_reconstruct_a_shortcut() {
        let (mut hook, events) = translate_hook();
        let mut t = legacy_translate();
        t.dictate_hotkey = None;
        t.quick_keys = Some(vec!["alt_r".into(), "q".into()]);
        hook.set_translate(&t);
        ALTGR_DOWN.set(true);
        hook.release_stale(0x51, |k| k == VK_RMENU);
        ALTGR_DOWN.set(false);
        assert!(!hook.event(0x51, true).suppress);
        hook.event(0x51, false);
        hook.release_stale(0x51, |k| k == VK_RMENU || k == 0xa0);
        assert!(!hook.event(0x51, true).suppress);
        assert!(events.try_iter().next().is_none());
    }

    #[test]
    fn quick_recovers_a_missing_modifier_down_without_starting_other_actions() {
        let (mut hook, events) = translate_hook();
        let mut t = legacy_translate();
        t.quick_keys = Some(vec!["ctrl_l".into(), "shift_l".into(), "t".into()]);
        hook.set_translate(&t);
        let (ctrl, shift, key) = (0xa2, 0xa0, 0x54);
        hook.event(ctrl, true);
        hook.release_stale(key, |k| k == ctrl || k == shift);
        assert!(hook.event(key, true).suppress);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::QuickTranslate]);
    }

    #[test]
    fn paste_never_starts_translation_from_a_late_or_stale_shift() {
        let (mut hook, events) = translate_hook();
        let mut t = legacy_translate();
        t.quick_keys = Some(vec!["ctrl_l".into(), "shift_l".into(), "t".into()]);
        t.dictate_hotkey = Some(crate::settings::DictateHotkey {
            mode: HotkeyMode::Ptt,
            keys: vec!["ctrl_l".into(), "shift_l".into(), "v".into()],
        });
        hook.set_translate(&t);
        let (ctrl, shift, v, quick) = (0xa2, 0xa0, 0x56, 0x54);
        for key in [ctrl, shift, quick] {
            hook.event(key, true);
        }
        assert_eq!(events.try_recv(), Ok(Action::QuickTranslate));
        // Overlapping triggers must not turn a paste into a second shortcut.
        assert!(!hook.event(v, true).suppress);
        hook.event(v, false);
        assert!(events.try_iter().next().is_none());
        // Shift-up lost while the shortcut that opened the window is still active.
        hook.release_stale(v, |key| key == ctrl);
        assert!(!hook.event(v, true).suppress);
        assert!(!hook.keys.down.contains(&shift));
        hook.event(quick, false);
        // Shift for the next command arrives before V-up.
        assert!(!hook.event(shift, true).suppress);
        hook.event(v, false);
        assert!(events.try_iter().next().is_none());
        assert!(hook.event(v, true).suppress);
        hook.event(v, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::TranslatePress, Action::Release]);
    }

    #[test]
    fn a_ctrl_whose_release_was_missed_never_completes_a_combo() {
        let (mut hook, events) = translate_hook();
        let mut t = legacy_translate();
        t.quick_keys = Some(vec!["ctrl_l".into(), "shift_l".into(), "t".into()]);
        hook.set_translate(&t);
        // Ctrl went down, its key-up never reached the hook.
        hook.event(0xa2, true);
        let physical = |down: &'static [u32]| move |vk: u32| down.contains(&vk);
        // Shift, then T twice: Ctrl is up on the real keyboard.
        for (key, held) in [(0xa0, &[0xa0][..]), (0x54, &[0xa0, 0x54][..]), (0x54, &[0xa0, 0x54][..])] {
            hook.release_stale(key, physical(held));
            assert!(!hook.event(key, true).suppress, "T must reach the app");
            if key == 0x54 {
                hook.event(0x54, false);
            }
        }
        hook.event(0xa0, false);
        assert!(events.try_iter().next().is_none(), "no translate window without Ctrl");

        // A real Ctrl+Shift+T still works, and keys that are really held are kept.
        for (key, held) in [(0xa2, &[0xa2][..]), (0xa0, &[0xa2, 0xa0][..]), (0x54, &[0xa2, 0xa0, 0x54][..])] {
            hook.release_stale(key, physical(held));
            hook.event(key, true);
        }
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::QuickTranslate]);
    }

    #[test]
    fn a_held_dictation_combo_survives_the_stale_key_check() {
        // Alt+E dictation: typing releases the forwarded Alt on purpose, the real Alt is held.
        let (actions, events) = mpsc::channel();
        let mut hook = HookState {
            lock_available: Arc::default(),
            keys: KeyState::new(&Hotkey {
                lock_key: "space".into(),
                mode: HotkeyMode::Ptt,
                keys: vec!["alt_l".into(), "e".into()],
            }),
            actions,
            latest: 0,
            capture: None,
            captured_down: BTreeSet::new(),
            translate: Vec::new(),
        };
        hook.event(0xa4, true);
        hook.event(0x45, true);
        // Another key while dictating: the system thinks Alt is up after the injected release.
        hook.release_stale(0x41, |_| false);
        hook.event(0x41, true);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::Press]);
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
    fn alt_r_hold_starts_and_release_stops_translate_dictation() {
        let (mut hook, events) = translate_hook();
        assert!(hook.event(0xa5, true).suppress);
        hook.event(0xa5, true); // auto-repeat
        hook.event(0xa5, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::TranslatePress, Action::Release]);
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
    fn ctrl_alt_t_fires_translate_text_once_and_suppresses_t() {
        let (mut hook, events) = translate_hook();
        assert!(!hook.event(0xa2, true).suppress);
        assert!(!hook.event(0xa4, true).suppress);
        let t = hook.event(0x54, true);
        assert!(t.suppress);
        assert!(t.mask_menu, "Alt was forwarded, so its release must not open the menu bar");
        assert!(hook.event(0x54, false).suppress);
        hook.event(0xa4, false);
        hook.event(0xa2, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::TranslateText]);
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
    fn held_ctrl_alt_t_does_not_repeat() {
        let (mut hook, events) = translate_hook();
        hook.event(0xa2, true);
        hook.event(0xa4, true);
        for _ in 0..5 {
            assert!(hook.event(0x54, true).suppress);
        }
        hook.event(0x54, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::TranslateText]);
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
    fn ctrl_alt_y_fires_show_translation_and_l_next_language() {
        let (mut hook, events) = translate_hook();
        hook.event(0xa2, true);
        hook.event(0xa4, true);
        hook.event(0x59, true);
        hook.event(0x59, false);
        hook.event(0x4c, true);
        hook.event(0x4c, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::ShowTranslation, Action::NextLanguage]);
    }

    #[test]
    fn right_ctrl_still_dictates_with_other_bindings_present() {
        let (mut hook, events) = translate_hook();
        hook.event(0xa3, true);
        hook.event(0xa3, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::Press, Action::Release]);
    }

    #[test]
    fn disabled_binding_never_fires() {
        let (mut hook, events) = translate_hook();
        let mut t = legacy_translate();
        t.text_keys = None;
        t.dictate_hotkey = None;
        hook.set_translate(&t);
        hook.event(0xa2, true);
        hook.event(0xa4, true);
        assert!(!hook.event(0x54, true).suppress);
        hook.event(0x54, false);
        hook.event(0xa4, false);
        hook.event(0xa2, false);
        hook.event(0xa5, true);
        hook.event(0xa5, false);
        assert!(events.try_iter().next().is_none());
    }

    #[test]
    fn next_language_rebuild_keeps_held_suppression() {
        // Ctrl+Alt+L changes the target, which rebuilds the bindings while L is still down.
        let (mut hook, events) = translate_hook();
        hook.event(0xa2, true);
        hook.event(0xa4, true);
        hook.event(0x4c, true);
        let mut t = legacy_translate();
        t.target = "Russian".into();
        hook.set_translate(&t);
        assert!(hook.event(0x4c, false).suppress, "the L key-up must not reach the app");
        hook.event(0xa4, false);
        hook.event(0xa2, false);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::NextLanguage]);
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
    fn rebuild_while_translate_dictation_is_held_still_releases() {
        let (mut hook, events) = translate_hook();
        hook.event(0xa5, true);
        let mut t = legacy_translate();
        t.style = crate::settings::TranslateStyle::Raw;
        hook.set_translate(&t);
        assert!(hook.event(0xa5, false).suppress);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [Action::TranslatePress, Action::Release]);
    }

    #[test]
    fn escape_cancels_once() {
        let (mut hook, events) = translate_hook();
        hook.event(0xa5, true);
        hook.event(0x1b, true);
        hook.event(0x1b, false);
        hook.event(0xa5, false);
        let got: Vec<_> = events.try_iter().collect();
        assert_eq!(got.iter().filter(|a| **a == Action::Cancel).count(), 1, "{got:?}");
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
    fn up_locks_a_held_translate_dictation() {
        let (mut hook, events) = translate_hook();
        hook.lock_available.store(1, Ordering::Release);
        hook.event(0xa5, true);
        assert!(hook.event(UP_ARROW, true).suppress);
        hook.event(UP_ARROW, false);
        hook.event(0xa5, false);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [Action::TranslatePress, Action::Lock { held: true }, Action::Release]
        );
    }

    #[test]
    fn lock_is_edge_triggered_with_or_without_the_ptt_combo() {
        for (id, vk) in [("space", 0x20), ("up", UP_ARROW)] {
            let (actions, events) = mpsc::channel();
            let mut hook = HookState {
                lock_available: Arc::default(),
                keys: KeyState::new(&Hotkey {
                    lock_key: id.into(),
                    mode: HotkeyMode::Ptt,
                    keys: vec!["ctrl_r".into()],
                }),
                actions,
                latest: 0,
                capture: None,
                captured_down: BTreeSet::new(),
                translate: Vec::new(),
            };
            assert!(!hook.event(vk, true).suppress);
            hook.event(vk, false);
            hook.event(0xa3, true);
            hook.lock_available.store(1, Ordering::Release);
            for held in [true, true, true, false] {
                if !held {
                    hook.event(0xa3, false);
                }
                assert!(hook.event(vk, true).suppress);
                hook.lock_available.store(2, Ordering::Release);
                assert!(hook.event(vk, true).suppress);
                assert!(hook.event(vk, false).suppress);
            }
            assert_eq!(
                events.try_iter().collect::<Vec<_>>(),
                [
                    Action::Press,
                    Action::Lock { held: true },
                    Action::Lock { held: true },
                    Action::Lock { held: true },
                    Action::Release,
                    Action::Lock { held: false }
                ]
            );
        }
    }

    #[test]
    fn closed_picker_cannot_rearm_or_disturb_newer_capture() {
        let (actions, _) = mpsc::channel();
        let mut hook = HookState {
            lock_available: Arc::default(),
            keys: KeyState::new(&Hotkey {
                lock_key: "up".into(),
                mode: HotkeyMode::Ptt,
                keys: vec!["ctrl_r".into()],
            }),
            actions,
            latest: 0,
            capture: None,
            captured_down: BTreeSet::new(),
            translate: Vec::new(),
        };
        hook.control(Control::Cancel(1));
        let (reply, rx) = mpsc::channel();
        hook.control(Control::Capture(1, reply));
        assert_eq!(rx.try_recv().unwrap(), Captured::Cancelled);
        let (reply, rx) = mpsc::channel();
        hook.control(Control::Capture(2, reply));
        assert_eq!(rx.try_recv().unwrap(), Captured::Preview(String::new()));
        hook.control(Control::Input(1, 0x41, true));
        hook.control(Control::Cancel(1));
        assert!(hook.capture.as_ref().unwrap().keys.is_empty());
        hook.control(Control::Cancel(2));
        assert_eq!(rx.try_recv().unwrap(), Captured::Cancelled);
        assert_eq!(hook.event(0xa3, true).action, Some(Action::Press));
    }

    #[test]
    fn up_arrow_locks_only_a_held_recording_and_swallows_repeats_and_release() {
        let (actions, events) = mpsc::channel();
        let mut hook = HookState {
            lock_available: Arc::default(),
            keys: KeyState::new(&Hotkey {
                lock_key: "up".into(),
                mode: HotkeyMode::Ptt,
                keys: vec!["space".into(), "i".into()],
            }),
            actions,
            latest: 0,
            capture: None,
            captured_down: BTreeSet::new(),
            translate: Vec::new(),
        };
        hook.event(0x20, true);
        hook.event(0x49, true);
        assert!(!hook.event(UP_ARROW, true).suppress);
        hook.lock_available.store(1, Ordering::Relaxed);
        assert!(!hook.event(UP_ARROW, true).suppress);
        assert!(!hook.event(UP_ARROW, false).suppress);
        assert!(hook.event(UP_ARROW, true).suppress);
        hook.lock_available.store(0, Ordering::Relaxed);
        assert!(hook.event(UP_ARROW, true).suppress);
        hook.event(0x49, false);
        assert!(hook.event(UP_ARROW, false).suppress);
        assert!(!hook.event(UP_ARROW, true).suppress);
        hook.event(UP_ARROW, false);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [Action::Press, Action::Lock { held: true }, Action::Release]
        );

        hook.control(Control::Configure(Hotkey {
            lock_key: "f8".into(),
            mode: HotkeyMode::Ptt,
            keys: vec!["space".into(), "i".into()],
        }));
        hook.lock_available.store(1, Ordering::Relaxed);
        hook.event(0x49, true);
        assert!(!hook.event(UP_ARROW, true).suppress);
        hook.event(UP_ARROW, false);
        assert!(hook.event(0x77, true).suppress);
        assert!(hook.event(0x77, false).suppress);
        hook.event(0x49, false);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [Action::Press, Action::Lock { held: true }, Action::Release]
        );

        hook.event(0x49, true);
        hook.event(ESC, true);
        assert!(!hook.event(0x77, true).suppress);
        hook.event(0x77, false);
        hook.event(0x49, false);
        hook.keys.mode = HotkeyMode::Toggle;
        hook.event(0x49, true);
        assert!(!hook.event(0x77, true).suppress);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [Action::Press, Action::Cancel, Action::Toggle]
        );
    }

    #[test]
    fn capture_previews_and_waits_for_both_releases_before_rebinding() {
        for (first, second, ids, title) in [
            (0xa4, 0x56, ["alt_l", "v"], "Left Alt + V"),
            (0xa4, 0x52, ["alt_l", "r"], "Left Alt + R"),
            (0x20, 0x49, ["space", "i"], "Space + I"),
            (0xa5, 0x57, ["alt_r", "w"], "Right Alt + W"),
        ] {
            let (actions, events) = mpsc::channel();
            let mut hook = HookState {
                lock_available: Arc::default(),
                keys: KeyState::new(&Hotkey {
                    lock_key: "up".into(),
                    mode: HotkeyMode::Ptt,
                    keys: vec!["ctrl_r".into()],
                }),
                actions,
                latest: 0,
                capture: None,
                captured_down: BTreeSet::new(),
                translate: Vec::new(),
            };
            let (reply, result) = mpsc::channel();
            hook.keys.down.insert(first);
            hook.control(Control::Capture(1, reply));
            assert_eq!(result.try_recv().unwrap(), Captured::Preview(String::new()));
            assert!(hook.event(first, true).suppress);
            assert!(hook.event(first, true).suppress);
            if second == 0x49 {
                hook.control(Control::Input(1, second, true));
            } else {
                assert!(hook.event(second, true).suppress);
            }
            assert!(matches!(result.try_recv(), Ok(Captured::Preview(_))));
            #[cfg(target_os = "macos")]
            let title = title.replace(" Alt ", " Option ");
            assert_eq!(result.try_recv().unwrap(), Captured::Preview(title.into()));
            assert!(hook.event(second, false).suppress);
            assert!(result.try_recv().is_err());
            assert!(hook.event(first, false).suppress);
            let Captured::Finished(keys) = result.try_recv().unwrap() else {
                panic!()
            };
            assert_eq!(keys, ids);
            hook.control(Control::Configure(Hotkey {
                lock_key: "up".into(),
                mode: HotkeyMode::Ptt,
                keys,
            }));
            hook.event(first, true);
            assert!(hook.event(second, true).suppress);
            hook.event(first, false);
            assert!(hook.event(second, false).suppress);
            assert_eq!(
                events.try_iter().collect::<Vec<_>>(),
                [Action::Press, Action::Release]
            );
        }
    }

    // Button presses invalidate pending edits. Resolve only the destination window.
    // Never retain coordinates, intercept clicks or inspect fields on this thread.
    #[cfg(all(windows, feature = "desktop"))]
    unsafe extern "system" fn cancel_on_click(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
        };
        if code == 0 && matches!(message as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN) {
            crate::desktop::layout::cancel();
            use windows_sys::Win32::UI::WindowsAndMessaging::{WindowFromPoint, GetAncestor, GA_ROOT, MSLLHOOKSTRUCT};
            if message as u32 == WM_LBUTTONDOWN {
                let point = unsafe { (*(data as *const MSLLHOOKSTRUCT)).pt };
                crate::desktop::caption_window::ink::press(point.x, point.y);
            }
            if crate::desktop::navigation::active() {
                let root = unsafe { GetAncestor(WindowFromPoint((*(data as *const MSLLHOOKSTRUCT)).pt), GA_ROOT) };
                crate::desktop::navigation::interrupt(root as usize);
            }
        }
        unsafe { CallNextHookEx(null_mut(), code, message, data) }
    }

    #[cfg(windows)]
    unsafe extern "system" fn callback(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        if code == 0 {
            let event = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
            let down = matches!(message as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let up = matches!(message as u32, WM_KEYUP | WM_SYSKEYUP);
            if down {
                if let Some(i) = MODIFIERS.iter().position(|&vk| vk == event.vkCode) {
                    SEEN[i].fetch_add(1, Ordering::AcqRel);
                }
            }
            if (down || up) && event.vkCode == VK_RMENU && event.flags & LLKHF_INJECTED == 0 {
                let capturing = HOOK.with_borrow(|state| state.as_ref().is_some_and(|s| s.capture.is_some()));
                let pass = if down {
                    if !RALT_HELD.replace(true) {
                        ALTGR_DOWN.set(!capturing && altgr_layout_active());
                    }
                    ALTGR_DOWN.get()
                } else {
                    RALT_HELD.set(false);
                    ALTGR_DOWN.replace(false)
                };
                if pass {
                    return unsafe { CallNextHookEx(null_mut(), code, message, data) };
                }
            }
            if down || up {
                let decision = HOOK.with_borrow_mut(|state| {
                    state
                        .as_mut()
                        .filter(|state| {
                            event.flags & LLKHF_INJECTED == 0
                                || state.capture.is_some()
                                || state.captured_down.contains(&event.vkCode)
                        })
                        .map_or_else(Decision::default, |state| {
                            if down && event.flags & LLKHF_INJECTED == 0 {
                                state.release_stale(event.vkCode, |vk| {
                                    let state = unsafe { GetAsyncKeyState(vk as i32) };
                                    (state as u16) & 0x8000 != 0
                                });
                            }
                            let decision = state.event(event.vkCode, down);
                            #[cfg(feature = "desktop")]
                            if down && event.flags & LLKHF_INJECTED == 0 {
                                let plain = !decision.suppress && state.capture.is_none() && !ALTGR_DOWN.get()
                                    && !state.keys.down.iter().any(|key| modifier(key) && !matches!(*key, 0xa0 | 0xa1));
                                let switch = event.vkCode == 0x09
                                    && state.keys.down.iter().any(|key| matches!(*key, 0xa4 | 0xa5));
                                if crate::desktop::navigation::active() && !decision.suppress && !modifier(&event.vkCode) && !switch {
                                    let window = unsafe { GetForegroundWindow() } as usize;
                                    if plain && matches!(event.vkCode, 0x20 | 0x30..=0x5a | 0x60..=0x6f | 0xba..=0xe2) {
                                        crate::desktop::navigation::typed(window);
                                    } else {
                                        crate::desktop::navigation::interrupt(window);
                                    }
                                }
                                crate::desktop::layout::input(
                                    plain && event.vkCode == 0x20 && !state.keys.down.iter().any(modifier),
                                    // Cyrillic letters also occupy US punctuation keys.
                                    plain && matches!(event.vkCode, 0x41..=0x5a | 0xba | 0xbc | 0xbe | 0xc0 | 0xdb | 0xdd | 0xde),
                                    plain && event.vkCode == 0x08,
                                );
                            }
                            decision
                        })
                });
                if decision.mask_menu {
                    let mut keys = [INPUT::default(); 2];
                    for (input, flags) in keys.iter_mut().zip([0, KEYEVENTF_KEYUP]) {
                        input.r#type = INPUT_KEYBOARD;
                        input.Anonymous.ki = KEYBDINPUT {
                            wVk: 0xff,
                            dwFlags: flags,
                            ..KEYBDINPUT::default()
                        };
                    }
                    unsafe {
                        SendInput(2, keys.as_ptr(), std::mem::size_of::<INPUT>() as i32);
                    }
                }
                if decision.suppress {
                    return 1;
                }
            }
        }
        unsafe { CallNextHookEx(null_mut(), code, message, data) }
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub use platform_hook::{Captured, Hook};

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[test]
    fn only_a_press_the_hook_never_got_counts_as_missed() {
        let seen = |count| [0, 0, count, 0, 0, 0, 0, 0];
        let mut watch = Watch::default();
        let mut poll = |count, down: bool| watch.missed(seen(count), [false, false, down, false, false, false, false, false]);
        assert!(!poll(0, false));
        // A working hook, with auto-repeat.
        for (count, down) in [(1, true), (2, true), (9, true), (9, false), (9, false)] {
            assert!(!poll(count, down));
        }
        // The hook counted the press before Windows marked the key as held.
        assert!(!poll(10, false));
        assert!(!poll(10, true));
        assert!(!poll(10, false));
        assert!(!poll(10, false));
        // No event for this press: reported once, then again only for the next press.
        assert!(poll(10, true));
        assert!(!poll(10, true));
        assert!(!poll(10, false));
        assert!(poll(10, true));
        // Alive again.
        assert!(!poll(10, false));
        assert!(!poll(11, true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_e_typing_neutralizes_only_the_forwarded_alt() {
        let mut keys = KeyState::new(&Hotkey {
            mode: HotkeyMode::Ptt,
            keys: vec!["alt_l".into(), "e".into()],
            lock_key: "space".into(),
        });
        assert!(!keys.event(0xa4, true).suppress);
        assert_eq!(keys.event(0x45, true).action, Some(Action::Press));
        assert_eq!(keys.forwarded_modifiers(), vec![0xa4]);
        assert!(keys.satisfied());
        assert_eq!(keys.event(0x45, false).action, Some(Action::Release));
        assert!(!keys.event(0xa4, false).suppress);
        assert!(keys.forwarded_modifiers().is_empty());
    }

    #[test]
    fn unrelated_modifiers_and_typing_do_not_trigger_alt_e() {
        let mut keys = KeyState::new(&Hotkey {
            mode: HotkeyMode::Ptt,
            keys: vec!["alt_l".into(), "e".into()],
            lock_key: "space".into(),
        });
        for (vk, down) in [(0xa2,true),(0xa4,true),(0x45,true),(0xa2,false),(0x45,false),
                           (0xa4,false),(0x45,true),(0xa4,true),(0x45,false)] {
            let d = keys.event(vk, down);
            assert!(!d.suppress && d.action.is_none());
        }
        assert_eq!(keys.event(0x45, true).action, Some(Action::Press));
    }

    #[test]
    fn function_key_codes_are_checked_before_conversion() {
        assert_eq!(key_code("f1"), Some(0x70));
        assert_eq!(key_code("f24"), Some(0x87));
        assert_eq!(key_code("f4294967295"), None);
    }

    #[test]
    fn right_ctrl_alone_starts_and_stops_once() {
        let mut state = KeyState::new(&Hotkey {
            lock_key: "up".into(),
            mode: HotkeyMode::Ptt,
            keys: vec!["ctrl_r".into()],
        });
        assert_eq!(state.event(0xa2, true).action, None);
        assert_eq!(state.event(0xa3, true).action, None);
        assert_eq!(state.event(0xa3, false).action, None);
        assert_eq!(state.event(0xa2, false).action, None);
        assert_eq!(state.event(0xa3, true).action, Some(Action::Press));
        let held = state.event(0xa3, true);
        assert!(held.suppress);
        assert_eq!(held.action, None);
        assert_eq!(state.event(0xa3, false).action, Some(Action::Release));
    }

    #[test]
    fn toggle_masks_win_menu_and_suppresses_only_matching_release() {
        let mut state = KeyState::new(&Hotkey {
            lock_key: "up".into(),
            mode: HotkeyMode::Toggle,
            keys: vec!["win_l".into(), "v".into()],
        });
        assert!(!state.event(0x5b, true).suppress);
        let toggle = state.event(0x56, true);
        assert!(toggle.suppress && toggle.mask_menu);
        assert_eq!(toggle.action, Some(Action::Toggle));
        assert!(!state.event(0x5b, false).suppress);
        assert!(state.event(0x56, false).suppress);
    }

    #[test]
    fn escape_cancels_without_stopping_or_retriggering_a_held_combo() {
        let mut state = KeyState::new(&Hotkey {
            lock_key: "up".into(),
            mode: HotkeyMode::Ptt,
            keys: vec!["ctrl_r".into()],
        });
        assert_eq!(state.event(0xa3, true).action, Some(Action::Press));
        assert_eq!(state.event(ESC, true).action, Some(Action::Cancel));
        assert_eq!(state.event(0xa3, true).action, None);
        assert_eq!(state.event(0xa3, false).action, None);
    }
}
