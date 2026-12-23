//! Keep the exact writable range alive while editing. An unreadable selection
//! must never expand into a select-all, and focus changes cancel replacement.
use windows::Win32::{
    System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED},
    UI::Accessibility::*,
};

/// UTF-16 units read from a field. More than an action accepts, so a longer text is refused and never cut.
const READ: i32 = 2 * crate::selection::MAX_CLOUD_ACTION as i32 + 2;
/// Programs apply a selection in their own time: Chromium never showed it at once, and mostly within 10 ms.
const SELECTED: std::time::Duration = std::time::Duration::from_millis(600);

pub struct Field {
    ui: IUIAutomation,
    focus: Box<dyn Fn(&IUIAutomation) -> Option<IUIAutomationElement>>,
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
        Self::open(|ui| unsafe { ui.GetFocusedElement().ok() })
    }

    fn open(focus: impl Fn(&IUIAutomation) -> Option<IUIAutomationElement> + 'static) -> Option<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let ui: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let field = focus(&ui)?;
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
            let text = input.GetText(READ).ok()?.to_string();
            if text.trim().is_empty() {
                return None;
            }
            Some(Self {
                ui,
                focus: Box::new(focus),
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
                .CompareElements(&self.field, &(self.focus)(&self.ui)?)
                .ok()?
                .as_bool()
                || !expected.Compare(&selection(&self.pattern)?).ok()?.as_bool()
                || self.input.GetText(READ).ok()?.to_string() != self.text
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
    /// The whole field is selected and still holds the text that was read. Compares the text: Chromium puts
    /// the ends of the same selection on other nodes, so its ranges never compare as equal.
    fn all_selected(&self) -> Option<()> {
        unsafe {
            writable(&self.field)?;
            let same = self.ui.CompareElements(&self.field, &(self.focus)(&self.ui)?).ok()?.as_bool()
                && self.pattern.DocumentRange().ok()?.GetText(READ).ok()?.to_string() == self.text
                && selection(&self.pattern)?.GetText(READ).ok()?.to_string() == self.text;
            same.then_some(())
        }
    }
    pub fn select(&self) -> Option<()> {
        self.same(&self.selection)?;
        if !self.whole {
            return Some(());
        }
        unsafe {
            self.input.Select().ok()?;
        }
        let started = std::time::Instant::now();
        loop {
            if self.all_selected().is_some() {
                return Some(());
            }
            if started.elapsed() > SELECTED {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    /// Asked once more right before the paste, without waiting: by then the answer is in the clipboard, and
    /// the user's own content comes back after a fixed time.
    pub fn ready(&self) -> bool {
        if self.whole { self.all_selected() } else { self.same(&self.selection) }.is_some()
    }
    /// Give the caret back, also in a window that is no longer in front: a field left selected would
    /// lose its text to the next key.
    pub fn restore(&self) {
        let left_selected = || unsafe {
            Some(selection(&self.pattern)?.GetText(READ).ok()?.to_string() == self.text)
        };
        if self.whole && left_selected() == Some(true) {
            unsafe {
                let _ = self.selection.Select();
            }
        }
    }
}

#[test]
#[ignore = "run with bench/browser_layout.py --actions on an isolated Windows desktop"]
fn a_browser_field_is_replaced_as_a_whole() {
    let window = std::env::var("AERRA_LAYOUT_TEST_WINDOW").unwrap().parse::<usize>().unwrap();
    let focused = move |ui: &IUIAutomation| unsafe {
        let root = ui.ElementFromHandle(windows::Win32::Foundation::HWND(window as _)).ok()?;
        assert!(root.CurrentName().ok()?.to_string().starts_with("Aerra editor fixture"));
        let focus = ui.CreatePropertyCondition(UIA_HasKeyboardFocusPropertyId, &true.into()).ok()?;
        root.FindFirst(TreeScope_Descendants, &focus).ok()
    };
    let field = Field::open(focused).expect("no readable field");
    assert!(field.whole);
    let started = std::time::Instant::now();
    assert!(field.select().is_some(), "the selection was not recognised");
    println!("selected after {} ms", started.elapsed().as_millis());
    assert!(field.ready());
    field.restore();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!field.ready(), "the field stayed selected");
}
