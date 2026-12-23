//! Translate text: what the user selected, whether it came from their own field, and where the
//! translation goes. Pure decisions here; the Windows probe is `focus_kind`.
//! Rules: docs/superpowers/specs/2026-12-13-translate-mode-design.md, "Classification rule".
use crate::translate::Target;

/// Longest text of one translation request, and of a text action with a local model.
pub const MAX_CHARS: usize = 5000;
/// Longest text of a text action with a cloud model: about twenty minutes of speech.
pub const MAX_CLOUD_ACTION: usize = 20_000;
/// One whole translation, the same limit as translate.aerra.io. It is sent in parts of MAX_CHARS.
pub const MAX_TRANSLATION: usize = 50_000;

/// What UI Automation says about the focused element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusKind {
    /// A writable field. `selection_len` is the field's own selection when it has a TextPattern.
    Editable { selection_len: Option<usize> },
    ReadOnly,
    Protected,
    /// Nothing readable (WhatsApp's WinUI/WebView2 bridge): treated as the user's field.
    Unknown,
}

/// "Translate" may replace; "Show translation" opens the editor without replacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Translate,
    Show,
    Prompt(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Translate this text. `from_field`: it is the user's own field content, so it may be replaced.
    Use { text: String, from_field: bool },
    SelectAllThenCopy,
    AskToSelect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Replace,
    Quick,
    Popup { can_replace: bool },
}

fn non_blank(copied: Option<String>) -> Option<String> {
    copied.filter(|s| !s.trim().is_empty())
}

/// After Ctrl+C: use the copied text, select the whole field, or ask for a selection.
pub fn decide(kind: &FocusKind, mode: Mode, copied: Option<String>) -> Next {
    match (non_blank(copied), kind) {
        // The caret's field has no selection, yet something was copied: it came from outside
        // the field (a Telegram message selected while the caret stays in the input).
        (Some(text), FocusKind::Editable { selection_len: Some(0) }) => Next::Use { text, from_field: false },
        (Some(text), FocusKind::Editable { .. } | FocusKind::Unknown) => Next::Use { text, from_field: true },
        (_, FocusKind::Protected) => Next::AskToSelect,
        (Some(text), FocusKind::ReadOnly) => Next::Use { text, from_field: false },
        (None, FocusKind::Editable { .. } | FocusKind::Unknown) if mode == Mode::Translate => {
            Next::SelectAllThenCopy
        }
        (None, _) => Next::AskToSelect,
    }
}

/// After Ctrl+A, Ctrl+C: the whole field, or nothing to translate.
pub fn after_select_all(copied: Option<String>) -> Next {
    non_blank(copied).map_or(Next::AskToSelect, |text| Next::Use { text, from_field: true })
}

/// Counted like the text field and the site do, in UTF-16 units.
pub fn check_translation(text: &str) -> Result<(), &'static str> {
    if text.encode_utf16().take(MAX_TRANSLATION + 1).count() > MAX_TRANSLATION {
        Err("text_too_long")
    } else {
        Ok(())
    }
}

/// The text of a text action, before anything is sent.
pub fn check_action(text: &str, local: bool) -> Result<(), &'static str> {
    if text.chars().count() > if local { MAX_CHARS } else { MAX_CLOUD_ACTION } {
        Err("translate_too_long")
    } else {
        Ok(())
    }
}

/// Replace in place only for the user's own text, in the same window, into the chosen target.
pub fn output_decision(mode: Mode, from_field: bool, target: &Target, same_window: bool) -> Output {
    if mode == Mode::Show {
        return Output::Quick;
    }
    match target {
        // Already in the target language: the user is reading, not writing.
        Target::Reverse(_) | Target::NoOther => Output::Popup { can_replace: false },
        Target::Same(_) if mode == Mode::Translate && from_field && same_window => Output::Replace,
        Target::Same(_) => Output::Popup { can_replace: from_field },
    }
}

/// Classify the focused element with COM UI Automation. Any failure is `Unknown`.
#[cfg(windows)]
pub fn focus_kind() -> (FocusKind, impl Fn() -> bool) {
    use windows::Win32::{
        System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED},
        UI::Accessibility::{
            CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationValuePattern,
            UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_TextPatternId, UIA_ValuePatternId,
        },
    };
    let mut identity = None;
    let mut probe = || -> windows::core::Result<FocusKind> {
        unsafe {
            // Already initialized on this thread is fine (S_FALSE or RPC_E_CHANGED_MODE).
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let element = uia.GetFocusedElement()?;
            if element.CurrentIsPassword()?.as_bool() {
                return Ok(FocusKind::Protected);
            }
            identity = Some((uia, element.clone()));
            let control = element.CurrentControlType()?;
            let value = element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok();
            let text = element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).ok();
            let read_only = match &value {
                Some(v) => v.CurrentIsReadOnly()?.as_bool(),
                None => text.is_none(),
            };
            let edit = control == UIA_EditControlTypeId || control == UIA_DocumentControlTypeId;
            if value.is_none() && text.is_none() && !edit {
                return Ok(FocusKind::Unknown);
            }
            if !edit || read_only || !element.CurrentIsKeyboardFocusable()?.as_bool() {
                return Ok(FocusKind::ReadOnly);
            }
            let selection_len = text.and_then(|t| {
                let ranges = t.GetSelection().ok()?;
                let mut len = 0;
                for i in 0..ranges.Length().ok()? {
                    len += ranges.GetElement(i).ok()?.GetText(-1).ok()?.len();
                }
                Some(len)
            });
            Ok(FocusKind::Editable { selection_len })
        }
    };
    let kind = probe().unwrap_or(FocusKind::Unknown);
    // Compare the original field after clipboard waits. Never read its text to recheck it.
    let still_safe = move || unsafe {
        let Some((ui, original)) = &identity else { return false };
        let Ok(current) = ui.GetFocusedElement() else { return false };
        current.CurrentIsPassword().is_ok_and(|flag| !flag.as_bool())
            && ui.CompareElements(original, &current).is_ok_and(|same| same.as_bool())
    };
    (kind, still_safe)
}

#[cfg(not(windows))]
pub fn focus_kind() -> (FocusKind, impl Fn() -> bool) {
    (FocusKind::Unknown, || true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_input_never_becomes_a_translation_or_a_select_all() {
        for mode in [Mode::Translate, Mode::Show] {
            for text in [None, copied("protected")] {
                assert_eq!(decide(&FocusKind::Protected, mode, text), Next::AskToSelect);
            }
        }
    }

    const FIELD: FocusKind = FocusKind::Editable { selection_len: Some(5) };
    const CARET_ONLY: FocusKind = FocusKind::Editable { selection_len: Some(0) };
    fn copied(s: &str) -> Option<String> {
        Some(s.into())
    }
    fn same() -> Target {
        Target::Same("English (US)".into())
    }

    #[test]
    fn decide_selection_wins() {
        assert_eq!(
            decide(&FIELD, Mode::Translate, copied("привет")),
            Next::Use { text: "привет".into(), from_field: true }
        );
    }

    #[test]
    fn decide_editable_without_selection_selects_all() {
        assert_eq!(decide(&CARET_ONLY, Mode::Translate, None), Next::SelectAllThenCopy);
        let unknown_len = FocusKind::Editable { selection_len: None };
        assert_eq!(decide(&unknown_len, Mode::Translate, None), Next::SelectAllThenCopy);
    }

    #[test]
    fn decide_blank_copy_counts_as_nothing() {
        assert_eq!(decide(&CARET_ONLY, Mode::Translate, copied("  \n")), Next::SelectAllThenCopy);
    }

    #[test]
    fn decide_readonly_without_selection_asks() {
        assert_eq!(decide(&FocusKind::ReadOnly, Mode::Translate, None), Next::AskToSelect);
    }

    #[test]
    fn decide_unknown_without_selection_selects_all() {
        // WhatsApp: UI Automation sees nothing; the user is most likely writing.
        assert_eq!(decide(&FocusKind::Unknown, Mode::Translate, None), Next::SelectAllThenCopy);
    }

    #[test]
    fn decide_show_mode_never_selects_all() {
        for kind in [CARET_ONLY, FocusKind::Unknown, FocusKind::ReadOnly] {
            assert_eq!(decide(&kind, Mode::Show, None), Next::AskToSelect);
        }
    }

    #[test]
    fn decide_editable_zero_field_selection_but_copied_is_not_from_field() {
        // Telegram: a received message is selected while the caret stays in the input.
        assert_eq!(
            decide(&CARET_ONLY, Mode::Translate, copied("hello")),
            Next::Use { text: "hello".into(), from_field: false }
        );
    }

    #[test]
    fn decide_editable_with_field_selection_is_from_field() {
        assert_eq!(
            decide(&FIELD, Mode::Translate, copied("hello")),
            Next::Use { text: "hello".into(), from_field: true }
        );
    }

    #[test]
    fn decide_readonly_and_unknown_selection() {
        assert_eq!(
            decide(&FocusKind::ReadOnly, Mode::Translate, copied("hi")),
            Next::Use { text: "hi".into(), from_field: false }
        );
        assert_eq!(
            decide(&FocusKind::Unknown, Mode::Translate, copied("hi")),
            Next::Use { text: "hi".into(), from_field: true }
        );
    }

    #[test]
    fn select_all_result() {
        assert_eq!(after_select_all(copied("весь текст")), Next::Use { text: "весь текст".into(), from_field: true });
        assert_eq!(after_select_all(None), Next::AskToSelect);
        assert_eq!(after_select_all(copied(" ")), Next::AskToSelect);
    }

    #[test]
    fn too_long_refused_before_network() {
        for (local, most) in [(true, 5000), (false, 20_000)] {
            assert_eq!(check_action(&"я".repeat(most + 1), local), Err("translate_too_long"));
            assert_eq!(check_action(&"я".repeat(most), local), Ok(()));
        }
        assert_eq!(check_translation(&"я".repeat(50_001)), Err("text_too_long"));
        assert_eq!(check_translation(&"я".repeat(50_000)), Ok(()));
    }

    #[test]
    fn output_decision_editable_same_window_replaces() {
        assert_eq!(output_decision(Mode::Translate, true, &same(), true), Output::Replace);
    }

    #[test]
    fn output_decision_unknown_replaces() {
        // Unknown selections count as from_field (decide), so the same rule applies.
        assert_eq!(output_decision(Mode::Translate, true, &same(), true), Output::Replace);
    }

    #[test]
    fn output_decision_focus_moved_shows_popup_with_replace() {
        assert_eq!(output_decision(Mode::Translate, true, &same(), false), Output::Popup { can_replace: true });
    }

    #[test]
    fn output_decision_not_from_field_shows_popup_without_replace() {
        assert_eq!(output_decision(Mode::Translate, false, &same(), true), Output::Popup { can_replace: false });
    }

    #[test]
    fn show_opens_editor_without_replacement() {
        for field in [true, false] {
            for target in [same(), Target::Reverse("Russian".into())] {
                assert_eq!(output_decision(Mode::Show, field, &target, true), Output::Quick);
            }
        }
    }

    #[test]
    fn output_decision_reverse_always_popup() {
        let back = Target::Reverse("Russian".into());
        assert_eq!(output_decision(Mode::Translate, true, &back, true), Output::Popup { can_replace: false });
        assert_eq!(output_decision(Mode::Translate, true, &Target::NoOther, true), Output::Popup { can_replace: false });
    }
}
