//! Keep the exact writable range alive while editing. An unreadable selection
//! must never expand into a select-all. Another field or another text cancels the replacement.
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
                whole,
                text,
            })
        }
    }
    /// The user is still in the field that was read.
    fn focused(&self) -> bool {
        writable(&self.field).is_some()
            && (self.focus)(&self.ui).is_some_and(|now| unsafe {
                self.ui.CompareElements(&self.field, &now).is_ok_and(|same| same.as_bool())
            })
    }
    fn holds(&self, range: Option<IUIAutomationTextRange>) -> bool {
        range.and_then(|range| unsafe { range.GetText(READ).ok() }).is_some_and(|text| text.to_string() == self.text)
    }
    /// What the paste would replace still is the text that was read. Compares the text, not the ranges:
    /// Chromium puts the ends of the same selection on other nodes, and a page that draws its field again
    /// while the model works leaves the old range empty.
    fn selected(&self) -> bool {
        self.focused()
            && if self.whole {
                self.holds(unsafe { self.pattern.DocumentRange().ok() }) && self.holds(selection(&self.pattern))
            } else {
                selection(&self.pattern).is_some_and(|now| self.holds(Some(now.clone())) && !self.elsewhere(&now))
            }
    }
    /// The same word selected in another place: the first one is still there, and this is not it.
    fn elsewhere(&self, now: &IUIAutomationTextRange) -> bool {
        self.holds(Some(self.selection.clone()))
            && !unsafe { self.selection.Compare(now) }.is_ok_and(|same| same.as_bool())
    }
    /// The error names what changed, for the log.
    pub fn select(&mut self) -> Result<(), &'static str> {
        if !self.focused() {
            return Err("field_focus_changed");
        }
        if !self.whole {
            return if self.selected() { Ok(()) } else { Err("field_selection_changed") };
        }
        // The caret may have moved while the model worked: the whole field is replaced anyway.
        let whole = unsafe { self.pattern.DocumentRange() }.map_err(|_| "field_text_changed")?;
        if !self.holds(Some(whole.clone())) {
            return Err("field_text_changed");
        }
        if let Some(caret) = selection(&self.pattern) {
            self.selection = caret;
        }
        unsafe { whole.Select() }.map_err(|_| "field_not_selected")?;
        let started = std::time::Instant::now();
        while !self.selected() {
            if started.elapsed() > SELECTED {
                return Err("field_not_selected");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }
    /// Asked once more right before the paste, without waiting: by then the answer is in the clipboard, and
    /// the user's own content comes back after a fixed time.
    pub fn ready(&self) -> bool {
        self.selected()
    }
    /// Give the caret back, also in a window that is no longer in front: a field left selected would
    /// lose its text to the next key.
    pub fn restore(&self) {
        if self.whole && self.holds(selection(&self.pattern)) {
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
    let mut field = Field::open(focused).expect("no readable field");
    assert_eq!(field.whole, std::env::var_os("AERRA_ACTION_SELECTION").is_none());
    if let Ok(refused) = std::env::var("AERRA_ACTION_WHILE_WAITING") {
        // The model takes up to a minute: bench/browser_layout.py changes the page now.
        println!("read");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let result = field.select();
        println!("select: {result:?}");
        assert_eq!(result.is_err(), refused == "refused", "select after the page changed");
        return;
    }
    let started = std::time::Instant::now();
    assert!(field.select().is_ok(), "the selection was not recognised");
    println!("selected after {} ms", started.elapsed().as_millis());
    assert!(field.ready());
    field.restore();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!field.ready(), "the field stayed selected");
}
