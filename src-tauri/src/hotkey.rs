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

#[cfg(any(windows, target_os = "macos"))]
mod platform_hook {
    use super::*;
    use std::sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    };
    #[cfg(windows)]
    use std::{cell::RefCell, ptr::null_mut};
    use std::{io, sync::mpsc, thread};
    #[cfg(test)]
    const UP_ARROW: u32 = 0x26;
    #[cfg(windows)]
    use windows_sys::Win32::{
        Foundation::{LPARAM, LRESULT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Input::KeyboardAndMouse::{
                SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
            },
            WindowsAndMessaging::{
                CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
                UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, PM_NOREMOVE,
                WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
            },
        },
    };

    #[cfg(windows)]
    const CONTROL_MESSAGE: u32 = WM_APP + 1;
    #[derive(Debug, PartialEq)]
    pub enum Captured {
        Preview(String),
        Finished(Vec<String>),
        Cancelled,
    }

    enum Control {
        Configure(Hotkey),
        #[cfg(windows)]
        BeginTyping,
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
    }

    #[cfg(windows)]
    thread_local! {
        static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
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
                    });
                });
                // This thread owns the Windows message queue and the hook for its entire life.
                unsafe {
                    let mut msg = MSG::default();
                    PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                    let native = SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(callback),
                        GetModuleHandleW(null_mut()),
                        0,
                    );
                    if native.is_null() {
                        let _ = ready.send(Err(io::Error::last_os_error()));
                        return;
                    }
                    let _ = ready.send(Ok(GetCurrentThreadId()));
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        if msg.message == CONTROL_MESSAGE {
                            for command in rx.try_iter() {
                                if matches!(command, Control::BeginTyping) {
                                    let modifiers = HOOK.with_borrow(|slot| {
                                        slot.as_ref()
                                            .filter(|s| s.capture.is_none() && s.keys.satisfied())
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

        pub fn configure(&self, hotkey: Hotkey) -> Result<(), &'static str> {
            self.control(Control::Configure(hotkey))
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
        fn control(&mut self, command: Control) {
            match command {
                #[cfg(windows)]
                Control::BeginTyping => unreachable!("handled outside the hook borrow"),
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
            let held = self.keys.satisfied();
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
            decision
        }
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

    #[cfg(windows)]
    unsafe extern "system" fn callback(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        if code == 0 {
            let event = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
            let down = matches!(message as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let up = matches!(message as u32, WM_KEYUP | WM_SYSKEYUP);
            if down || up {
                let decision = HOOK.with_borrow_mut(|state| {
                    state
                        .as_mut()
                        .filter(|state| {
                            event.flags & LLKHF_INJECTED == 0
                                || state.capture.is_some()
                                || state.captured_down.contains(&event.vkCode)
                        })
                        .map_or_else(Decision::default, |state| state.event(event.vkCode, down))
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
