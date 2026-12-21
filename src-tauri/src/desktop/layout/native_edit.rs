//! Some standard Windows Edit controls expose a value but no UIA text range.
//! Only inspect a short, writable field with the caret at the end. The caller
//! verifies the focused HWND, input serial and layout before and after the read.
use super::*;
use windows_sys::Win32::UI::Controls::{EM_GETPASSWORDCHAR, EM_GETSEL};

pub(super) fn needs_native_caret(ui: &IUIAutomation, handle: usize) -> bool {
    let mut name = [0u16; 8];
    let len = unsafe { GetClassNameW(handle as _, name.as_mut_ptr(), name.len() as i32) };
    if len != 4 || !String::from_utf16_lossy(&name[..4]).eq_ignore_ascii_case("Edit") {
        return false;
    }
    // Preserve range support for providers that can read long documents
    // and text in the middle of a field.
    unsafe {
        let available = ui
            .ElementFromHandle(windows::Win32::Foundation::HWND(handle as _))
            .and_then(|field| field.GetCurrentPropertyValue(UIA_IsTextPatternAvailablePropertyId));
        available.is_ok_and(|value| {
            value.Anonymous.Anonymous.vt == windows::Win32::System::Variant::VT_BOOL
                && bool::try_from(&value).ok() == Some(false)
        })
    }
}

fn query(handle: usize, message: u32) -> Option<usize> {
    let mut result = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            handle as _,
            message,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            30,
            &mut result,
        )
    };
    (ok != 0).then_some(result)
}

fn snapshot(ui: &IUIAutomation, handle: usize) -> Option<String> {
    unsafe {
        let style = GetWindowLongW(handle as _, GWL_STYLE);
        if style == 0
            || style & (ES_PASSWORD | ES_READONLY) != 0
            || query(handle, EM_GETPASSWORDCHAR)? != 0
        {
            return None;
        }
        let length = query(handle, WM_GETTEXTLENGTH)?;
        if !(1..=CONTEXT as usize).contains(&length) {
            return None;
        }
        // EM_GETSEL packs the two endpoints into the low and high words.
        let end = length | (length << 16);
        if query(handle, EM_GETSEL)? != end {
            return None;
        }
        let field = ui
            .ElementFromHandle(windows::Win32::Foundation::HWND(handle as _))
            .ok()?;
        if field.CurrentNativeWindowHandle().ok()?.0 as usize != handle
            || field.CurrentControlType().ok()? != UIA_EditControlTypeId
            || field.CurrentIsPassword().ok()?.as_bool()
            || !field.CurrentIsEnabled().ok()?.as_bool()
        {
            return None;
        }
        let value = field
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?;
        if value.CurrentIsReadOnly().ok()?.as_bool() {
            return None;
        }
        let text = value.CurrentValue().ok()?.to_string();
        (text.encode_utf16().count() == length && query(handle, EM_GETSEL)? == end).then_some(text)
    }
}

impl Services {
    pub(super) fn native_edit(
        &mut self,
        handle: usize,
        from: HKL,
        typed: usize,
        space: bool,
        valid: impl Fn() -> bool,
    ) -> Option<Correction> {
        if !valid() {
            return None;
        }
        let context = snapshot(&self.ui, handle)?;
        let recent = recent_text(&context, typed)?;
        let edit = self.candidate_in(&context, recent, from, space)?;
        (valid() && snapshot(&self.ui, handle)? == context && valid()).then_some(edit)
    }
}
