//! Keep the exact writable range alive while editing. An unreadable selection
//! must never expand into a select-all, and focus changes cancel replacement.
use windows::Win32::{
    System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED},
    UI::Accessibility::*,
};

pub struct Field {
    ui: IUIAutomation,
    field: IUIAutomationElement,
    pattern: IUIAutomationTextPattern,
    selection: IUIAutomationTextRange,
    input: IUIAutomationTextRange,
    whole: bool,
    pub text: String,
}

fn selection(pattern: &IUIAutomationTextPattern) -> Option<IUIAutomationTextRange> {
    unsafe {
        let list = pattern.GetSelection().ok()?;
        if list.Length().ok()? != 1 {
            return None;
        }
        list.GetElement(0).ok()
    }
}

fn writable(field: &IUIAutomationElement) -> Option<()> {
    unsafe {
        if field.CurrentIsPassword().ok()?.as_bool()
            || !field.CurrentHasKeyboardFocus().ok()?.as_bool()
            || ![UIA_EditControlTypeId, UIA_DocumentControlTypeId]
                .contains(&field.CurrentControlType().ok()?)
            || field
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()?
                .CurrentIsReadOnly()
                .ok()?
                .as_bool()
        {
            return None;
        }
        Some(())
    }
}

impl Field {
    pub fn read() -> Option<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let ui: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let field = ui.GetFocusedElement().ok()?;
            writable(&field)?;
            let pattern = field
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let selection = selection(&pattern)?;
            let whole = selection
                .CompareEndpoints(
                    TextPatternRangeEndpoint_Start,
                    &selection,
                    TextPatternRangeEndpoint_End,
                )
                .ok()?
                == 0;
            let input = if whole {
                pattern.DocumentRange().ok()?
            } else {
                selection.Clone().ok()?
            };
            let text = input.GetText(10002).ok()?.to_string();
            if text.trim().is_empty() {
                return None;
            }
            Some(Self {
                ui,
                field,
                pattern,
                selection,
                input,
                whole,
                text,
            })
        }
    }
    fn same(&self, expected: &IUIAutomationTextRange) -> Option<()> {
        unsafe {
            writable(&self.field)?;
            if !self
                .ui
                .CompareElements(&self.field, &self.ui.GetFocusedElement().ok()?)
                .ok()?
                .as_bool()
                || !expected.Compare(&selection(&self.pattern)?).ok()?.as_bool()
                || self.input.GetText(10002).ok()?.to_string() != self.text
                || (self.whole
                    && !self
                        .pattern
                        .DocumentRange()
                        .ok()?
                        .Compare(&self.input)
                        .ok()?
                        .as_bool())
            {
                return None;
            }
            Some(())
        }
    }
    pub fn select(&self) -> Option<()> {
        self.same(&self.selection)?;
        if self.whole {
            unsafe {
                self.input.Select().ok()?;
            }
        }
        self.same(&self.input)
    }
    pub fn restore(&self) {
        if self.whole && self.same(&self.input).is_some() {
            unsafe {
                let _ = self.selection.Select();
            }
        }
    }
}
