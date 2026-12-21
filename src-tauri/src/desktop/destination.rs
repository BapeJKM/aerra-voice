//! One dictation owns one destination. Never retrieve field contents, names or titles.
//! Comparing fields does not establish a conversation ID across dictations.
use crate::inject;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Default)]
pub(super) struct Destination {
    window: Option<usize>,
    #[cfg(windows)]
    field: Option<win::Field>,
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
            field: window.and_then(win::Field::capture),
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
            let verify = || self.field.as_ref().is_some_and(win::Field::matches);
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
        reply: mpsc::Sender<bool>,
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
                    let original = focused(&ui).filter(safe)?;
                    if started.elapsed() > WAIT {
                        return None;
                    }
                    let before = offset(&original);
                    for check in rx {
                        let same = focused(&ui).filter(safe).is_some_and(|current| unsafe {
                            ui.CompareElements(&original, &current)
                                .is_ok_and(|v| v.as_bool())
                                && check.previous.as_deref().is_none_or(|previous| {
                                    follows(&current, before, previous).is_some()
                                })
                        });
                        check.reply.send(same).ok()?;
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

        fn same_element(&self, previous: Option<String>) -> bool {
            let (tx, rx) = mpsc::channel();
            self.requests
                .send(Check {
                    previous,
                    reply: tx,
                })
                .is_ok()
                && rx.recv_timeout(WAIT).unwrap_or(false)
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
