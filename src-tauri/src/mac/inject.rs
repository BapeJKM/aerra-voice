use crate::settings::OutputMode;
use std::sync::atomic::{AtomicBool, Ordering};
type Result<T> = std::result::Result<T, &'static str>;
extern "C" {
    fn av_front() -> usize;
    fn av_output(
        target: usize,
        data: *const u8,
        len: usize,
        mode: i32,
        keep: bool,
        flag: *const AtomicBool,
    ) -> bool;
}
#[no_mangle]
extern "C" fn av_cancelled(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Acquire)
}
/// The layout hint is Windows-only for now: macOS keeps auto-detect.
pub fn keyboard_langid(_window: usize) -> Option<u16> {
    None
}

pub fn foreground() -> Option<usize> {
    let pid = unsafe { av_front() };
    (pid != 0).then_some(pid)
}
static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub fn restore_clipboard(_: bool) -> bool {
    BUSY.try_lock().is_ok()
}
pub async fn wait_for_restore() -> bool {
    for _ in 0..100 {
        if restore_clipboard(false) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}
fn output(target: usize, text: &str, mode: i32, keep: bool, flag: &AtomicBool) -> Result<()> {
    let _guard = BUSY.lock().map_err(|_| "clipboard_busy")?;
    if flag.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    if unsafe { av_output(target, text.as_ptr(), text.len(), mode, keep, flag) } {
        Ok(())
    } else if mode == 0 {
        Err("clipboard_busy")
    } else {
        Err("injection_failed")
    }
}
pub fn copy(_: usize, text: &str) -> Result<()> {
    output(0, text, 0, true, &AtomicBool::new(false))
}
pub fn copy_if_active(_owner: usize, text: &str, cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    output(0, text, 0, true, cancelled)
}
/// macOS keeps the live draft: no Backspace replay there yet.
pub fn replace_typed(
    _owner: usize,
    _target: Option<usize>,
    _typed: &str,
    _text: &str,
    _cancelled: &AtomicBool,
) -> Result<()> {
    Err("injection_failed")
}

pub fn type_live(target: Option<usize>, text: &str, cancelled: &AtomicBool) -> Result<()> {
    let pid = target.ok_or("injection_focus_failed")?;
    for ch in text.chars() {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if foreground() != target {
            return Err("injection_focus_changed");
        }
        output(pid, ch.encode_utf8(&mut [0; 4]), 1, false, cancelled)?;
    }
    Ok(())
}
pub fn inject(
    owner: usize,
    target: Option<usize>,
    text: &str,
    mode: OutputMode,
    keep: bool,
    cancelled: &AtomicBool,
) -> Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    if mode == OutputMode::Type {
        type_live(target, text, cancelled)?;
        return if keep {
            copy_if_active(owner, text, cancelled)
        } else {
            Ok(())
        };
    }
    if target.is_none() || foreground() != target {
        return Err("injection_focus_changed");
    }
    output(target.unwrap(), text, 2, keep, cancelled)
}
pub(crate) fn paste_current(owner: usize, target: usize, text: &str) -> Result<()> {
    inject(
        owner,
        Some(target),
        text,
        OutputMode::Paste,
        false,
        &AtomicBool::new(false),
    )
}

/// Translate mode reads selections on Windows only for now.
pub fn wait_for_modifiers_released(_: std::time::Duration) -> bool {
    true
}

pub fn copy_selection(_owner: usize, _source: Option<usize>, _select_all: bool, _cancelled: &AtomicBool) -> Result<Option<String>> {
    Err("unsupported")
}

pub fn copy_selection_checked(owner: usize, source: Option<usize>, select_all: Option<&mut bool>,
    cancelled: &AtomicBool, _still_safe: &dyn Fn() -> bool) -> Result<Option<String>> {
    copy_selection(owner, source, select_all.is_some(), cancelled)
}

pub fn collapse_selection() {}
