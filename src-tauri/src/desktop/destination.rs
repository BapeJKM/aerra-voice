//! One dictation owns one destination. Never retrieve field contents, names or titles.
//! Comparing fields does not establish a conversation ID across dictations.
use crate::inject;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Default)]
pub(super) struct Destination {
    window: Option<usize>,
    #[cfg(windows)]
    field: Option<win::Field>,
    /// Clicks and navigation keys in the window at the start, when Windows reports them.
    #[cfg(windows)]
    epoch: Option<usize>,
    /// Why the last paste was refused, for the log.
    #[cfg(windows)]
    refused: std::sync::Arc<std::sync::Mutex<Option<&'static str>>>,
    #[cfg(windows)]
    pub ticket: Option<super::corrections::Ticket>,
    #[cfg(windows)]
    pub corrected: std::sync::Arc<AtomicBool>,
    #[cfg(windows)]
    _watch: Option<std::sync::Arc<super::navigation::Watch>>,
}

impl Destination {
    pub fn capture(window: Option<usize>) -> Self {
        Self {
            window,
            #[cfg(windows)]
            _watch: window.map(|_| super::navigation::Watch::begin()),
            #[cfg(windows)]
            epoch: window.and_then(super::navigation::stamp),
            #[cfg(windows)]
            field: window.and_then(win::Field::capture),
            #[cfg(windows)]
            refused: Default::default(),
            #[cfg(windows)]
            ticket: None,
            #[cfg(windows)]
            corrected: Default::default(),
        }
    }

    #[cfg(windows)]
    pub fn bind(
        &mut self,
        store: &super::corrections::Store,
        settings: &crate::settings::Settings,
    ) {
        self.ticket = self
            .field
            .as_ref()
            .and_then(|field| field.app())
            .and_then(|app| store.ticket(app, settings));
    }

    pub fn profile(&self, exclusions: &[String]) -> super::profile::Profile {
        #[cfg(windows)]
        if let Some(field) = &self.field {
            return field.profile(exclusions);
        }
        let _ = exclusions;
        super::profile::Profile::Unknown
    }

    #[cfg(windows)]
    pub fn scope(&self, exclusions: &[String]) -> Option<usize> {
        self.field
            .as_ref()?
            .permitted(exclusions)
            .then_some(self.window?)
    }

    #[cfg(windows)]
    pub fn same_draft_target(&self, current: &Self) -> bool {
        self.field
            .as_ref()
            .zip(current.field.as_ref())
            .is_some_and(|(old, now)| old.same_input(now) && old.matches())
    }

    #[cfg(windows)]
    pub fn continues(&self, current: &Self, previous: &str) -> bool {
        self.field
            .as_ref()
            .zip(current.field.as_ref())
            .is_some_and(|(old, now)| old.continues(now, previous))
    }

    /// Whether the text may go in. A program that does not describe its fields, or answers too late,
    /// is not a reason to withhold the user's words. A click or a navigation key is: the same field
    /// can belong to another chat by then.
    #[cfg(windows)]
    fn accepts(&self) -> bool {
        let touched = |window| super::navigation::stamp(window) != self.epoch;
        let verdict = match (&self.field, self.window) {
            (Some(field), Some(window)) => field.verdict(self.epoch.is_some(), &|| touched(window)),
            (None, Some(window)) => win::verdict(true, self.epoch.is_some(), touched(window), win::Seen::Unknown),
            _ => Ok(()),
        };
        *self.refused.lock().unwrap_or_else(|e| e.into_inner()) = verdict.err();
        verdict.is_ok()
    }

    /// Why the last paste was refused, for the log. Never asks the program again.
    #[cfg(windows)]
    pub fn refusal(&self) -> Option<&'static str> {
        self.refused.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub fn paste(
        &self,
        owner: usize,
        text: &str,
        keep: bool,
        cancel: &AtomicBool,
        #[cfg(windows)] hint: Option<&str>,
        #[cfg(windows)] valid: impl Fn() -> bool,
    ) -> Result<bool, &'static str> {
        #[cfg(windows)]
        {
            let _ = self.refusal();
            let verify = || self.accepts();
            let mut original = inject::clipboard_sequence();
            with_fallback(text, hint, |candidate, contextual| {
                let permission = contextual.then_some(&valid as &dyn Fn() -> bool);
                inject::paste_dictation(
                    owner,
                    self.window,
                    candidate,
                    keep,
                    cancel,
                    &mut original,
                    permission,
                    verify,
                )
            })
        }
        #[cfg(not(windows))]
        inject::inject(
            owner,
            self.window,
            text,
            crate::settings::OutputMode::Paste,
            keep,
            cancel,
        )
        .map(|_| false)
    }

    pub fn replace(
        &self,
        owner: usize,
        draft: &str,
        edit: &str,
        cancel: &AtomicBool,
        #[cfg(windows)] valid: impl Fn() -> bool,
    ) -> Result<(), &'static str> {
        #[cfg(windows)]
        let field = self.field.as_ref().ok_or("injection_focus_changed")?;
        inject::replace_typed(
            owner,
            self.window,
            draft,
            edit,
            cancel,
            #[cfg(windows)]
            // Strict: selecting and copying the draft sends Ctrl+C, which stops a program in a terminal.
            &|| field.matches() && valid(),
        )
    }
}

#[cfg(windows)]
fn with_fallback(
    raw: &str,
    hint: Option<&str>,
    mut send: impl FnMut(&str, bool) -> Result<(), &'static str>,
) -> Result<bool, &'static str> {
    if let Some(edited) = hint {
        match send(edited, true) {
            Ok(()) => return Ok(true),
            Err("context_expired") => {}
            Err(code) => return Err(code),
        }
    }
    send(raw, false)?;
    Ok(false)
}

#[cfg(all(test, windows))]
#[test]
fn revoked_context_only_retries_before_dispatch() {
    let mut calls = Vec::new();
    let result = with_fallback("input", Some("corrected"), |s, applied| {
        calls.push(s.to_owned());
        if applied {
            Err("context_expired")
        } else {
            Ok(())
        }
    });
    assert_eq!(result, Ok(false));
    assert_eq!(calls, ["corrected", "input"]);
    for code in [
        "cancelled",
        "focus_lost",
        "clipboard_changed",
        "injection_failed",
    ] {
        let mut count = 0;
        assert_eq!(
            with_fallback("input", Some("corrected"), |_, _| {
                count += 1;
                Err(code)
            }),
            Err(code)
        );
        assert_eq!(count, 1);
    }
    assert_eq!(
        with_fallback("input", Some("corrected"), |_, _| Ok(())),
        Ok(true)
    );
}

#[cfg(windows)]
mod win {
    use crate::{desktop::navigation, inject};
    use std::{sync::mpsc, thread, time::Duration};
    use windows::Win32::{
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        },
        UI::Accessibility::*,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetGUIThreadInfo, GetWindowThreadProcessId, GA_ROOT, GUITHREADINFO,
    };

    const WAIT: Duration = Duration::from_millis(300);

    #[derive(Clone, Copy, PartialEq)]
    struct Native {
        window: usize,
        process: u32,
        child: usize,
        epoch: Option<usize>,
    }

    impl Native {
        fn read(window: usize) -> Option<Self> {
            let epoch = navigation::stamp(window);
            if inject::foreground() != Some(window) {
                return None;
            }
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let mut process = 0;
            unsafe {
                if GetGUIThreadInfo(0, &mut info) == 0
                    || info.hwndFocus.is_null()
                    || GetAncestor(info.hwndFocus, GA_ROOT) as usize != window
                    || GetWindowThreadProcessId(window as _, &mut process) == 0
                {
                    return None;
                }
            }
            Some(Self {
                window,
                process,
                child: info.hwndFocus as usize,
                epoch,
            })
        }
    }

    struct Check {
        previous: Option<String>,
        reply: mpsc::Sender<Seen>,
    }

    /// What the program says about its focused field.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(super) enum Seen {
        Same,
        Other,
        Password,
        /// No answer in time, or nothing recognizable as a text field.
        Unknown,
    }

    /// `child`: the same native input window. `watched`: Windows reports clicks and keys to us.
    /// `touched`: a click or a navigation key since the start.
    pub(super) fn verdict(child: bool, watched: bool, touched: bool, seen: Seen) -> Result<(), &'static str> {
        match seen {
            _ if !child => Err("field_window_changed"),
            Seen::Password => Err("field_password"),
            Seen::Other => Err("field_changed"),
            _ if touched => Err("field_touched"),
            Seen::Same => Ok(()),
            Seen::Unknown if watched => Ok(()),
            // Nobody can exclude a click then, and the program does not say where the focus is.
            Seen::Unknown => Err("field_unknown"),
        }
    }

    fn password(element: &IUIAutomationElement) -> bool {
        unsafe { element.CurrentIsPassword().is_ok_and(|v| v.as_bool()) }
    }

    #[derive(Clone)]
    pub(super) struct Field {
        native: Native,
        requests: mpsc::Sender<Check>,
        typing: usize,
    }

    fn safe(element: &IUIAutomationElement) -> bool {
        unsafe {
            element.CurrentHasKeyboardFocus().is_ok_and(|v| v.as_bool())
                && element.CurrentIsEnabled().is_ok_and(|v| v.as_bool())
                && element.CurrentIsPassword().is_ok_and(|v| !v.as_bool())
                && element.CurrentControlType().is_ok_and(|kind| {
                    [
                        UIA_EditControlTypeId,
                        UIA_DocumentControlTypeId,
                        UIA_ComboBoxControlTypeId,
                    ]
                    .contains(&kind)
                })
                && element
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .map(|pattern| pattern.CurrentIsReadOnly().is_ok_and(|v| !v.as_bool()))
                    .unwrap_or_else(|_| {
                        let writable = || {
                            let pattern = element
                                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                                .ok()?;
                            let selection = pattern.GetSelection().ok()?;
                            if selection.Length().ok()? != 1 {
                                return None;
                            }
                            let attr = selection
                                .GetElement(0)
                                .ok()?
                                .GetAttributeValue(UIA_IsReadOnlyAttributeId)
                                .ok()?;
                            if attr.Anonymous.Anonymous.vt
                                != windows::Win32::System::Variant::VT_BOOL
                            {
                                return None;
                            }
                            Some(!bool::try_from(&attr).ok()?)
                        };
                        writable() == Some(true)
                    })
        }
    }

    // Measure only the collapsed caret offset. Never ask for the field text.
    // Unknown offsets and long or selected drafts disable continuity, not paste.
    fn caret(element: &IUIAutomationElement) -> Option<IUIAutomationTextRange> {
        unsafe {
            let text = element
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let selection = text.GetSelection().ok()?;
            if selection.Length().ok()? != 1 {
                return None;
            }
            let range = selection.GetElement(0).ok()?;
            let start = TextPatternRangeEndpoint_Start;
            if range
                .CompareEndpoints(start, &range, TextPatternRangeEndpoint_End)
                .ok()?
                != 0
            {
                return None;
            }
            Some(range)
        }
    }

    fn offset(element: &IUIAutomationElement) -> Option<i32> {
        unsafe {
            let text = element
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let start = TextPatternRangeEndpoint_Start;
            let range = caret(element)?;
            let moved = range
                .MoveEndpointByUnit(start, TextUnit_Character, -4097)
                .ok()?;
            let document = text.DocumentRange().ok()?;
            if !(-4096..=0).contains(&moved)
                || range.CompareEndpoints(start, &document, start).ok()? != 0
            {
                return None;
            }
            Some(-moved)
        }
    }

    // Ask only the original provider about the exact span we delivered.
    // No GetText, Value, clipboard, selection change or search outside that span.
    fn follows(element: &IUIAutomationElement, before: Option<i32>, previous: &str) -> Option<()> {
        let n = i32::try_from(previous.chars().count()).ok()?;
        if n == 0 || offset(element)? - before? != n {
            return None;
        }
        unsafe {
            let range = caret(element)?;
            if range
                .MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -n)
                .ok()?
                != -n
            {
                return None;
            }
            let needle = windows::core::BSTR::from(previous);
            let found = range.FindText(&needle, false, false).ok()?;
            if range.Compare(&found).ok()?.as_bool() {
                return Some(());
            }
            // Some providers have two tree positions at the visual end of a
            // paragraph. Require the exact start and identical last character.
            let start = TextPatternRangeEndpoint_Start;
            let end = TextPatternRangeEndpoint_End;
            (range.CompareEndpoints(start, &found, start).ok()? == 0
                && range.MoveEndpointByUnit(end, TextUnit_Character, -1).ok()? == -1
                && found.MoveEndpointByUnit(end, TextUnit_Character, -1).ok()? == -1
                && range.CompareEndpoints(end, &found, end).ok()? == 0)
                .then_some(())
        }
    }

    impl Field {
        pub(super) fn capture(window: usize) -> Option<Self> {
            let initial = navigation::typing(window);
            let native = Native::read(window)?;
            // If hook installation failed, retain the original one-shot input
            // check for ordinary paste and disallow all context reuse.
            let timestamp = || {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                    GetLastInputInfo, LASTINPUTINFO,
                };
                let mut last = LASTINPUTINFO {
                    cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
                    dwTime: 0,
                };
                (unsafe { GetLastInputInfo(&mut last) } != 0).then_some(last.dwTime)
            };
            let fallback = if native.epoch.is_none() {
                Some(timestamp()?)
            } else {
                None
            };
            let mut first = true;
            Self::start(native, move |ui| unsafe {
                if Native::read(window) != Some(native) {
                    return None;
                }
                let element = ui.GetFocusedElement().ok()?;
                if first
                    && (initial != navigation::typing(window)
                        || fallback.is_some() && timestamp() != fallback)
                {
                    return None;
                }
                first = false;
                (Native::read(window) == Some(native)).then_some(element)
            })
        }

        // COM objects never leave the worker. A stalled provider cannot block the
        // recording thread indefinitely. Dropping the last sender ends this worker.
        fn start(
            native: Native,
            mut focused: impl FnMut(&IUIAutomation) -> Option<IUIAutomationElement> + Send + 'static,
        ) -> Option<Self> {
            let typing = navigation::typing(native.window);
            let (requests, rx) = mpsc::channel::<Check>();
            let started = std::time::Instant::now();
            thread::Builder::new()
                .spawn(move || {
                    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()? };
                    struct Apartment;
                    impl Drop for Apartment {
                        fn drop(&mut self) {
                            unsafe { CoUninitialize() }
                        }
                    }
                    let _apartment = Apartment;
                    let ui: IUIAutomation = unsafe {
                        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?
                    };
                    let first = focused(&ui);
                    let secret = first.as_ref().is_some_and(password);
                    let original = first.filter(safe).filter(|_| started.elapsed() <= WAIT);
                    let before = original.as_ref().and_then(offset);
                    for check in rx {
                        let seen = match focused(&ui) {
                            _ if secret => Seen::Password,
                            Some(current) if password(&current) => Seen::Password,
                            Some(current) if safe(&current) => match &original {
                                Some(original) => unsafe {
                                    match ui.CompareElements(original, &current) {
                                        Ok(same) if same.as_bool() => {
                                            if check.previous.as_deref().is_none_or(|previous| {
                                                follows(&current, before, previous).is_some()
                                            }) { Seen::Same } else { Seen::Other }
                                        }
                                        Ok(_) => Seen::Other,
                                        Err(_) => Seen::Unknown,
                                    }
                                },
                                None => Seen::Unknown,
                            },
                            _ => Seen::Unknown,
                        };
                        // The other side may have stopped waiting. Later checks still need this worker.
                        let _ = check.reply.send(seen);
                    }
                    Some(())
                })
                .ok()?;
            Some(Self {
                native,
                requests,
                typing,
            })
        }

        fn look(&self, previous: Option<String>) -> Seen {
            let (tx, rx) = mpsc::channel();
            // The worker is gone when Windows has no UI Automation for it.
            if self.requests.send(Check { previous, reply: tx }).is_err() {
                return Seen::Unknown;
            }
            rx.recv_timeout(WAIT).unwrap_or(Seen::Unknown)
        }

        fn same_element(&self, previous: Option<String>) -> bool {
            self.look(previous) == Seen::Same
        }

        pub(super) fn verdict(&self, watched: bool, touched: &dyn Fn() -> bool) -> Result<(), &'static str> {
            let seen = self.look(None);
            // Read after the answer, which can take a while. `epoch` is judged by `touched`.
            let child = Native::read(self.native.window)
                .is_none_or(|now| Native { epoch: self.native.epoch, ..now } == self.native);
            verdict(child, watched, touched(), seen)
        }

        pub(super) fn same_input(&self, current: &Self) -> bool {
            self.native.epoch.is_some()
                && self.native == current.native
                && self.typing == current.typing
                && self.typing == navigation::typing(self.native.window)
                && navigation::stamp(self.native.window) == self.native.epoch
        }

        pub(super) fn continues(&self, current: &Self, previous: &str) -> bool {
            self.same_input(current)
                && current.matches()
                && self.same_element(Some(previous.to_owned()))
                && Native::read(self.native.window) == Some(self.native)
                && self.typing == navigation::typing(self.native.window)
        }

        pub(super) fn app(&self) -> Option<String> {
            self.native.epoch?;
            crate::desktop::layout::executable(self.native.process)
        }

        pub(super) fn profile(&self, excluded: &[String]) -> crate::desktop::profile::Profile {
            use crate::desktop::profile::Profile;
            crate::desktop::layout::executable(self.native.process)
                .map(|name| Profile::classify(&name, excluded))
                .unwrap_or_default()
        }

        pub(super) fn permitted(&self, excluded: &[String]) -> bool {
            if self.native.epoch.is_none() {
                return false;
            }
            excluded.is_empty()
                || crate::desktop::layout::executable(self.native.process)
                    .is_some_and(|name| !excluded.iter().any(|entry| entry.to_lowercase() == name))
        }

        pub(super) fn matches(&self) -> bool {
            let active = || Native::read(self.native.window) == Some(self.native);
            active() && self.same_element(None) && active()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        #[ignore = "bench/browser_layout.py --targets only"]
        fn dictation_target_probe() {
            assert!(std::env::var("AERRA_PROBE_DESKTOP")
                .unwrap()
                .starts_with("AerraEditor"));
            let window: usize = std::env::var("AERRA_PROBE_WINDOW")
                .unwrap()
                .parse()
                .unwrap();
            navigation::available(true);
            let mut process = 0;
            assert_ne!(
                unsafe { GetWindowThreadProcessId(window as _, &mut process) },
                0
            );
            let name = crate::desktop::layout::executable(process).expect("fixture process");
            let native = Native {
                window,
                process,
                child: 0,
                epoch: Some(0),
            };
            let capture = || {
                Field::start(native, move |ui| unsafe {
                    let root = ui
                        .ElementFromHandle(windows::Win32::Foundation::HWND(window as _))
                        .ok()?;
                    let focus = ui
                        .CreatePropertyCondition(UIA_HasKeyboardFocusPropertyId, &true.into())
                        .ok()?;
                    // The hidden desktop reports a focused document and a focused
                    // edit in separate subtrees. Require exactly one focused edit.
                    let all = root.FindAll(TreeScope_Descendants, &focus).ok()?;
                    let mut found = None;
                    for index in 0..all.Length().ok()? {
                        let element = all.GetElement(index).ok()?;
                        if element.CurrentControlType().ok()? == UIA_EditControlTypeId {
                            if found.is_some() {
                                return None;
                            }
                            found = Some(element);
                        }
                    }
                    found
                })
                .unwrap()
            };
            let field = capture();
            use crate::desktop::profile::Profile;
            // Both the Chromium and Python fixtures have no automatic profile.
            assert_eq!(field.profile(&[]), Profile::Unknown);
            assert!(!field.permitted(&[name]));
            assert!(field.same_element(None));
            println!("target=ready");
            for line in std::io::stdin().lines() {
                let allowed = match line.unwrap().as_str() {
                    "capture" => capture().same_element(None),
                    "check" => field.same_element(None),
                    "continued" => field.same_element(Some("one two four".into())),
                    "related" => {
                        field.same_input(&field)
                            && field.same_element(Some("Qwen на RunPod.".into()))
                            && crate::desktop::context::spelling(
                                "Qwen на RunPod.",
                                "Запусти КВН на ран поде.",
                            )
                            .as_deref()
                                == Some("Запусти Qwen на RunPod.")
                    }
                    "navigate" => {
                        navigation::interrupt(window);
                        field.same_input(&field)
                    }
                    "typed" => {
                        navigation::typed(window);
                        field.same_input(&field)
                    }
                    _ => panic!("unknown probe command"),
                };
                println!("target={allowed}");
            }
        }

        #[test]
        fn only_a_proven_change_refuses_the_text() {
            // Without the mouse hook the same field is still proof enough, an unknown one is not.
            assert_eq!(super::verdict(true, false, false, Seen::Same), Ok(()));
            assert_eq!(super::verdict(true, false, false, Seen::Unknown), Err("field_unknown"));
            let verdict = |child, touched, seen| super::verdict(child, true, touched, seen);
            assert_eq!(verdict(true, false, Seen::Same), Ok(()));
            // Chrome or an Electron program that did not answer in time.
            assert_eq!(verdict(true, false, Seen::Unknown), Ok(()));
            // A chat program keeps one field for all chats: after a click it can be another chat.
            assert_eq!(verdict(true, true, Seen::Same), Err("field_touched"));
            assert_eq!(verdict(true, true, Seen::Unknown), Err("field_touched"));
            assert_eq!(verdict(true, false, Seen::Password), Err("field_password"));
            assert_eq!(verdict(true, false, Seen::Other), Err("field_changed"));
            assert_eq!(verdict(false, false, Seen::Same), Err("field_window_changed"));
        }

        #[test]
        fn a_program_without_a_known_text_field_still_gets_the_text() {
            let native = Native { window: 0, process: 7, child: 10, epoch: Some(0) };
            let field = Field::start(native, |_| None).unwrap();
            thread::sleep(Duration::from_millis(50));
            assert_eq!(field.look(None), Seen::Unknown);
            assert!(field.verdict(true, &|| false).is_ok());
            // A reply nobody waits for does not end the worker.
            let (tx, rx) = mpsc::channel();
            drop(rx);
            field.requests.send(Check { previous: None, reply: tx }).unwrap();
            thread::sleep(Duration::from_millis(50));
            assert!(field.requests.send(Check { previous: None, reply: mpsc::channel().0 }).is_ok());
            // Reusing earlier text as context still needs proof.
            assert!(!field.same_element(None));
            assert!(!field.matches());
            let window = 0x7a10;
            navigation::available(true);
            let start = || super::super::Destination {
                window: Some(window), epoch: navigation::stamp(window), ..Default::default()
            };
            // Another test can interrupt every window at once, so a refused start is tried again.
            let unknown = (0..20).map(|_| start()).find(|d| d.accepts()).expect("an untouched window");
            assert!(unknown.refusal().is_none());
            navigation::interrupt(window);
            assert!(!unknown.accepts());
            assert_eq!(unknown.refusal(), Some("field_touched"));
            // Without the mouse hook a click cannot be excluded.
            let blind = super::super::Destination { window: Some(window), ..Default::default() };
            assert!(!blind.accepts());
        }

        #[test]
        fn window_process_and_child_must_all_match() {
            let start = Native {
                window: 4,
                process: 7,
                child: 10,
                epoch: Some(0),
            };
            assert!(
                start
                    != Native {
                        epoch: Some(1),
                        ..start
                    }
            );
            assert!(start != Native { window: 6, ..start });
            assert!(
                start
                    != Native {
                        process: 9,
                        ..start
                    }
            );
            assert!(start != Native { child: 11, ..start });
        }
    }
}
