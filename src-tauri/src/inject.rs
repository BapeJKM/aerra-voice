use crate::settings::OutputMode;
use std::{
    mem::size_of,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE, HWND},
    Graphics::Gdi::{DeleteEnhMetaFile, DeleteMetaFile, DeleteObject},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
            GetClipboardOwner, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW,
            SetClipboardData, METAFILEPICT,
        },
        Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
        Ole::{
            OleDuplicateData, CF_BITMAP, CF_ENHMETAFILE, CF_METAFILEPICT, CF_OWNERDISPLAY,
            CF_PALETTE, CF_UNICODETEXT,
        },
        Threading::{AttachThreadInput, GetCurrentThreadId},
    },
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, GetKeyboardLayout, SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
            KEYEVENTF_EXTENDEDKEY, KEYEVENTF_UNICODE, VK_CONTROL, VK_LEFT, VK_RIGHT, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
        },
        WindowsAndMessaging::{
            BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsWindow,
            SetForegroundWindow,
        },
    },
};

const ERROR: &str = "injection_failed";
const PASTE_SETTLE: Duration = Duration::from_millis(50);
const RESTORE_DELAY: Duration = Duration::from_millis(400);
static RESTORE: Mutex<Option<Restore>> = Mutex::new(None);
// Only the exact transition made while we owned the open clipboard is safe to accept.
static LAST_RESTORE: Mutex<Option<(u32, u32)>> = Mutex::new(None);

struct Restore {
    owner: usize,
    version: ClipboardVersion,
    previous: Vec<ClipboardData>,
    at: Instant,
}

#[derive(Clone, Copy)]
enum ClipboardVersion {
    Temporary(PasteTag),
    Sequence(u32),
}

impl ClipboardVersion {
    fn matches(self, clipboard: &Clipboard) -> bool {
        match self {
            Self::Temporary(tag) => clipboard.has_tag(tag),
            Self::Sequence(sequence) => unsafe { GetClipboardSequenceNumber() == sequence },
        }
    }
}

#[derive(Clone, Copy)]
struct PasteTag {
    format: u32,
    id: [u8; 16],
}

impl PasteTag {
    fn new() -> Result<Self, &'static str> {
        let name: Vec<_> = "AerraVoiceTemporaryPaste"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
        if format == 0 {
            return Err(ERROR);
        }
        Ok(Self {
            format,
            id: *uuid::Uuid::new_v4().as_bytes(),
        })
    }

    fn data(self) -> Result<ClipboardData, &'static str> {
        ClipboardData::from_slice(self.format, &self.id)
    }
}

pub fn restore_clipboard(force: bool) -> bool {
    let mut pending = RESTORE.lock().expect("restore lock");
    let Some(restore) = pending.as_mut() else {
        return true;
    };
    if !force && Instant::now() < restore.at {
        return false;
    }
    if let Ok(clipboard) = Clipboard::open(restore.owner) {
        if !restore.version.matches(&clipboard) || restore.replace(&clipboard).is_ok() {
            *pending = None;
        }
    }
    pending.is_none()
}

#[cfg(feature = "desktop")]
pub async fn wait_for_restore() -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !restore_clipboard(false) {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

impl Restore {
    fn replace(&mut self, clipboard: &Clipboard) -> Result<u32, &'static str> {
        let mut formats = self
            .previous
            .iter()
            .map(ClipboardData::duplicate)
            .collect::<Result<Vec<_>, _>>()?;
        let before = unsafe { GetClipboardSequenceNumber() };
        let result = clipboard.replace(&mut formats);
        if let Ok(after) = result {
            *LAST_RESTORE.lock().expect("restore version") = Some((before, after));
        }
        self.version = ClipboardVersion::Sequence(unsafe { GetClipboardSequenceNumber() });
        result
    }
}

/// Language id (LANGID) of the keyboard layout active in `window`'s thread.
pub fn keyboard_langid(window: usize) -> Option<u16> {
    let thread = unsafe { GetWindowThreadProcessId(window as HWND, std::ptr::null_mut()) };
    if thread == 0 {
        return None;
    }
    let layout = unsafe { GetKeyboardLayout(thread) } as usize;
    (layout != 0).then_some((layout & 0xFFFF) as u16)
}

pub fn foreground() -> Option<usize> {
    let window = unsafe { GetForegroundWindow() };
    (!window.is_null()).then_some(window as usize)
}

fn focus(target: usize) -> bool {
    let target = target as HWND;
    unsafe {
        if IsWindow(target) == 0 {
            return false;
        }
        let current = GetForegroundWindow();
        if current == target {
            return true;
        }
        let thread = GetCurrentThreadId();
        let foreground_thread = if current.is_null() {
            0
        } else {
            GetWindowThreadProcessId(current, ptr::null_mut())
        };
        let attached = foreground_thread != 0
            && thread != foreground_thread
            && AttachThreadInput(thread, foreground_thread, 1) != 0;
        BringWindowToTop(target);
        SetForegroundWindow(target);
        if attached {
            AttachThreadInput(thread, foreground_thread, 0);
        }
        GetForegroundWindow() == target
    }
}

struct Clipboard {
    owner: usize,
}

impl Clipboard {
    fn open(owner: usize) -> Result<Self, &'static str> {
        for _ in 0..10 {
            if unsafe { OpenClipboard(owner as HWND) } != 0 {
                return Ok(Self { owner });
            }
            thread::sleep(Duration::from_millis(8));
        }
        Err("clipboard_unavailable")
    }

    fn snapshot(&self) -> Result<Vec<ClipboardData>, &'static str> {
        let mut formats = Vec::new();
        let mut format = 0;
        loop {
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                return Ok(formats);
            }
            if format == u32::from(CF_OWNERDISPLAY) || (0x0200..=0x03ff).contains(&format) {
                return Err("clipboard_unsupported_format");
            }
            let source = unsafe { GetClipboardData(format) };
            if source.is_null() {
                return Err("clipboard_read_failed");
            }
            let copied = unsafe { OleDuplicateData(source, format as u16, GMEM_MOVEABLE) };
            if copied.is_null() {
                return Err("clipboard_snapshot_failed");
            }
            formats.push(ClipboardData {
                format,
                handle: copied as usize,
            });
        }
    }

    fn has_tag(&self, tag: PasteTag) -> bool {
        // Windows can synthesize text formats after CloseClipboard or on read.
        // The private tag identifies our write even if the sequence number changes.
        if unsafe { GetClipboardOwner() } != self.owner as HWND {
            return false;
        }
        let source = unsafe { GetClipboardData(tag.format) };
        if source.is_null() || unsafe { GlobalSize(source) } < tag.id.len() {
            return false;
        }
        let bytes = unsafe { GlobalLock(source) }.cast::<u8>();
        if bytes.is_null() {
            return false;
        }
        unsafe {
            let matches = std::slice::from_raw_parts(bytes, tag.id.len()) == tag.id;
            GlobalUnlock(source);
            matches
        }
    }

    fn replace(&self, formats: &mut [ClipboardData]) -> Result<u32, &'static str> {
        if unsafe { EmptyClipboard() } == 0 {
            return Err("clipboard_empty_failed");
        }
        for data in formats {
            if unsafe { SetClipboardData(data.format, data.handle as HANDLE) }.is_null() {
                return Err("clipboard_write_failed");
            }
            data.handle = 0;
        }
        Ok(unsafe { GetClipboardSequenceNumber() })
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

struct ClipboardData {
    format: u32,
    handle: usize,
}

impl ClipboardData {
    fn duplicate(&self) -> Result<Self, &'static str> {
        let copied =
            unsafe { OleDuplicateData(self.handle as HANDLE, self.format as u16, GMEM_MOVEABLE) };
        if copied.is_null() {
            return Err(ERROR);
        }
        Ok(Self {
            format: self.format,
            handle: copied as usize,
        })
    }

    fn exclusion() -> Result<Self, &'static str> {
        let name: Vec<_> = "ExcludeClipboardContentFromMonitorProcessing"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
        if format == 0 {
            return Err(ERROR);
        }
        Self::from_slice(format, &[0u16])
    }

    fn text(text: &str) -> Result<Self, &'static str> {
        let utf16: Vec<_> = text
            .encode_utf16()
            .filter(|unit| *unit != 0)
            .chain(Some(0))
            .collect();
        Self::from_slice(u32::from(CF_UNICODETEXT), &utf16)
    }

    fn from_slice<T: Copy>(format: u32, values: &[T]) -> Result<Self, &'static str> {
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(values)) };
        if memory.is_null() {
            return Err(ERROR);
        }
        let data = Self {
            format,
            handle: memory as usize,
        };
        let output = unsafe { GlobalLock(memory) }.cast::<T>();
        if output.is_null() {
            return Err(ERROR);
        }
        unsafe {
            ptr::copy_nonoverlapping(values.as_ptr(), output, values.len());
            GlobalUnlock(memory);
        }
        Ok(data)
    }
}

impl Drop for ClipboardData {
    fn drop(&mut self) {
        if self.handle == 0 {
            return;
        }
        let handle = self.handle as HANDLE;
        unsafe {
            match self.format as u16 {
                CF_BITMAP | CF_PALETTE => {
                    DeleteObject(handle);
                }
                CF_ENHMETAFILE => {
                    DeleteEnhMetaFile(handle);
                }
                CF_METAFILEPICT => {
                    let picture = GlobalLock(handle).cast::<METAFILEPICT>();
                    if !picture.is_null() {
                        DeleteMetaFile((*picture).hMF);
                        GlobalUnlock(handle);
                    }
                    GlobalFree(handle);
                }
                _ => {
                    GlobalFree(handle);
                }
            }
        }
    }
}

/// How long Ctrl+C may take to put the selection on the clipboard.
const COPY_WAIT: Duration = Duration::from_millis(300);

/// Wait until Ctrl, Alt, Shift and Win are up, so a synthetic Ctrl+C is not Ctrl+Alt+C.
pub fn wait_for_modifiers_released(max: Duration) -> bool {
    let deadline = Instant::now() + max;
    loop {
        let held = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
            .iter()
            .any(|vk| unsafe { GetAsyncKeyState(i32::from(*vk)) } < 0);
        if !held {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(15));
    }
}

fn chord(letter: u16) -> [INPUT; 4] {
    [
        key(VK_CONTROL, 0, 0),
        key(letter, 0, 0),
        key(letter, 0, KEYEVENTF_KEYUP),
        key(VK_CONTROL, 0, KEYEVENTF_KEYUP),
    ]
}

fn read_text(clipboard: &Clipboard) -> Option<String> {
    let _ = clipboard;
    unsafe {
        let source = GetClipboardData(u32::from(CF_UNICODETEXT));
        if source.is_null() {
            return None;
        }
        let units = GlobalSize(source) / 2;
        let data = GlobalLock(source).cast::<u16>();
        if data.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(data, units);
        let end = slice.iter().position(|u| *u == 0).unwrap_or(units);
        let text = String::from_utf16_lossy(&slice[..end]);
        GlobalUnlock(source);
        Some(text)
    }
}

/// Copy the focused app's selection (after Ctrl+A when `select_all`) and put the user's
/// clipboard back. `None` when Ctrl+C changed nothing within 300 ms.
pub fn copy_selection(
    owner: usize,
    source: Option<usize>,
    select_all: bool,
    cancelled: &AtomicBool,
) -> Result<Option<String>, &'static str> {
    let mut selected = false;
    copy_selection_checked(owner, source, select_all.then_some(&mut selected), cancelled, &|| true)
}

pub fn copy_selection_checked(
    owner: usize,
    source: Option<usize>,
    select_all: Option<&mut bool>,
    cancelled: &AtomicBool,
    still_safe: &dyn Fn() -> bool,
) -> Result<Option<String>, &'static str> {
    let check = || {
        if cancelled.load(Ordering::Acquire) { return Err("cancelled"); }
        if !still_safe() || foreground() != source { return Err("focus_lost"); }
        Ok(())
    };
    // A paste still settling needs its restore first, or our snapshot would hold the paste.
    let settle = Instant::now() + Duration::from_millis(1200);
    while !restore_clipboard(false) && Instant::now() < settle {
        thread::sleep(Duration::from_millis(25));
    }
    restore_clipboard(true);
    let previous = Clipboard::open(owner)?.snapshot()?;
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    if let Some(selected) = select_all {
        check()?;
        send(&chord(u16::from(b'A')))?;
        *selected = true;
        thread::sleep(Duration::from_millis(40));
    }
    check()?;
    let before = unsafe { GetClipboardSequenceNumber() };
    send(&chord(u16::from(b'C')))?;
    let deadline = Instant::now() + COPY_WAIT;
    while unsafe { GetClipboardSequenceNumber() } == before && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if unsafe { GetClipboardSequenceNumber() } == before {
        return Ok(None);
    }
    // Some apps write several formats one after another; let them finish.
    thread::sleep(Duration::from_millis(30));
    // Clipboard managers and Office can hold the clipboard for a while: keep trying for 1 s.
    let deadline = Instant::now() + Duration::from_secs(1);
    let clipboard = loop {
        match Clipboard::open(owner) {
            Ok(clipboard) => break Some(clipboard),
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    let Some(clipboard) = clipboard else {
        park_restore(owner, previous);
        return Err("clipboard_unavailable");
    };
    let text = read_text(&clipboard);
    let mut copy = previous.iter().map(ClipboardData::duplicate).collect::<Result<Vec<_>, _>>()?;
    if clipboard.replace(&mut copy).is_err() {
        drop(clipboard);
        park_restore(owner, previous);
    } else {
        drop(clipboard);
    }
    check()?;
    Ok(text)
}

/// Hand the user's clipboard to the pending-restore loop (Core polls `restore_clipboard`).
fn park_restore(owner: usize, previous: Vec<ClipboardData>) {
    *RESTORE.lock().expect("restore lock") = Some(Restore {
        owner,
        version: ClipboardVersion::Sequence(unsafe { GetClipboardSequenceNumber() }),
        previous,
        at: Instant::now(),
    });
}

/// Collapse a selection left by Ctrl+A (caret to its end), so the next keystroke cannot
/// replace the whole field or document.
pub fn collapse_selection() {
    let right = 0x27;
    let _ = send(&[key(right, 0, 0), key(right, 0, KEYEVENTF_KEYUP)]);
}

pub fn copy(owner: usize, text: &str) -> Result<(), &'static str> {
    let data = ClipboardData::text(text)?;
    Clipboard::open(owner)?.replace(&mut [data]).map(|_| ())
}

pub fn copy_if_active(
    owner: usize,
    text: &str,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    copy_checked(owner, text, cancelled, None)
}

fn copy_checked(
    owner: usize,
    text: &str,
    cancelled: &AtomicBool,
    expected: Option<u32>,
) -> Result<(), &'static str> {
    let data = ClipboardData::text(text)?;
    let clipboard = Clipboard::open(owner)?;
    check_write(cancelled, expected, unsafe { GetClipboardSequenceNumber() })?;
    clipboard.replace(&mut [data]).map(|_| ())
}

fn check_write(
    cancelled: &AtomicBool,
    expected: Option<u32>,
    current: u32,
) -> Result<(), &'static str> {
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    if expected.is_some_and(|version| {
        version != current
            && *LAST_RESTORE.lock().expect("restore version") != Some((version, current))
    }) {
        return Err("clipboard_changed");
    }
    Ok(())
}

fn key(vk: u16, scan: u16, flags: u32) -> INPUT {
    let mut input = INPUT {
        r#type: INPUT_KEYBOARD,
        ..INPUT::default()
    };
    input.Anonymous.ki = KEYBDINPUT {
        wVk: vk,
        wScan: scan,
        dwFlags: flags,
        ..KEYBDINPUT::default()
    };
    input
}

fn send(keys: &[INPUT]) -> Result<(), &'static str> {
    let count = keys.len() as u32;
    (unsafe { SendInput(count, keys.as_ptr(), size_of::<INPUT>() as i32) } == count)
        .then_some(())
        .ok_or(ERROR)
}

/// One keyboard batch for a verified text range. No clipboard access.
#[cfg(feature = "desktop")]
pub(crate) fn replace_word(window: usize, text: &str, still_current: impl FnOnce() -> bool) -> bool {
    // Mapped characters are one-to-one. Select and replace in a single batch
    // so no physical key can arrive in the middle of a synthetic selection.
    let mut batch = vec![key(VK_SHIFT, 0, 0)];
    for _ in text.chars() {
        batch.extend([
            key(VK_LEFT, 0, KEYEVENTF_EXTENDEDKEY),
            key(VK_LEFT, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        ]);
    }
    batch.push(key(VK_SHIFT, 0, KEYEVENTF_KEYUP));
    let result = type_text(text, |keys| { batch.extend_from_slice(keys); Ok(()) });
    result.is_ok() && foreground() == Some(window) && still_current() && send(&batch).is_ok()
}

fn type_text(
    text: &str,
    mut send_character: impl FnMut(&[INPUT]) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    for character in text.chars() {
        // Send both UTF-16 units of a supplementary character in the same call.
        let mut units = [0; 2];
        let units = character.encode_utf16(&mut units);
        let mut keys = [INPUT::default(); 4];
        for (&unit, pair) in units.iter().zip(keys.chunks_exact_mut(2)) {
            pair[0] = key(0, unit, KEYEVENTF_UNICODE);
            pair[1] = key(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        }
        send_character(&keys[..2 * units.len()])?;
    }
    Ok(())
}

#[cfg(feature = "desktop")]
pub fn type_live(
    target: Option<usize>,
    text: &str,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    // One SendInput per character: batching drops or repeats characters in some editors
    // (Windows 11 Notepad), and per-character input is still instant.
    type_text(text, |keys| {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if target.is_none() || foreground() != target {
            return Err("injection_focus_changed");
        }
        send(keys)
    })
}

/// Whitespace-insensitive comparison: fields may turn a typed newline into a space or nothing.
pub fn same_draft(on_screen: &str, typed: &str) -> bool {
    let squash = |s: &str| s.split_whitespace().collect::<String>();
    squash(on_screen) == squash(typed)
}

/// Replace the live draft just typed before the caret with `text`, only when it is provably
/// still there: select it with Shift+Left, copy, compare, then type over the selection. Any
/// mismatch (the user clicked elsewhere, typed, autocorrect, an emoji counted differently)
/// collapses the selection back and leaves the draft untouched. Err("draft_changed") then.
#[cfg(feature = "desktop")]
pub fn replace_typed(
    owner: usize,
    target: Option<usize>,
    typed: &str,
    text: &str,
    cancelled: &AtomicBool,
    verify: &dyn Fn() -> bool,
) -> Result<(), &'static str> {
    // Ctrl still held from the hotkey would turn Shift+Left into word selection.
    if !wait_for_modifiers_released(Duration::from_millis(1500)) {
        return Err("release_keys");
    }
    let check = || {
        if cancelled.load(Ordering::Acquire) {
            Err("cancelled")
        } else if target.is_none() || foreground() != target {
            Err("injection_focus_changed")
        } else {
            Ok(())
        }
    };
    check()?;
    if !verify() { return Err("focus_lost"); }
    check()?;
    let count = typed.chars().count();
    send(&[key(VK_SHIFT, 0, 0)])?;
    let mut selecting = Ok(());
    for _ in 0..count {
        selecting = check().and_then(|()| {
            send(&[
                key(VK_LEFT, 0, KEYEVENTF_EXTENDEDKEY),
                key(VK_LEFT, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
            ])
        });
        if selecting.is_err() {
            break;
        }
    }
    let _ = send(&[key(VK_SHIFT, 0, KEYEVENTF_KEYUP)]);
    selecting?;
    thread::sleep(Duration::from_millis(40));
    let selected = copy_selection_checked(owner, target, None, cancelled, verify);
    let matches = matches!(&selected, Ok(Some(s)) if same_draft(s, typed));
    if !matches {
        if foreground() != target || !verify() { return Err("focus_lost"); }
        check()?;
        // Right collapses the selection to its end: the caret goes back where it was.
        let _ = send(&[
            key(VK_RIGHT, 0, KEYEVENTF_EXTENDEDKEY),
            key(VK_RIGHT, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        ]);
        selected?;
        return Err("draft_changed");
    }
    check()?;
    // Pasting replaces the selection.
    paste_prompt(owner, target.ok_or("focus_lost")?, text, false, cancelled, verify)
}

pub(crate) fn clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn inject(
    owner: usize,
    target: Option<usize>,
    text: &str,
    mode: OutputMode,
    keep: bool,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    let mut original = clipboard_sequence();
    if !target.is_some_and(focus) {
        if keep && mode == OutputMode::Paste {
            copy_checked(owner, text, cancelled, Some(original))?;
        }
        return Err("injection_focus_failed");
    }
    thread::sleep(PASTE_SETTLE);
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    if foreground() != target {
        if keep && mode == OutputMode::Paste {
            copy_checked(owner, text, cancelled, Some(original))?;
        }
        return Err("injection_focus_changed");
    }
    if mode == OutputMode::Type {
        let result = type_text(text, |keys| {
            if cancelled.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            if foreground() != target {
                return Err("injection_focus_changed");
            }
            send(keys)
        });
        result?;
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if keep {
            copy_if_active(owner, text, cancelled)?;
        }
        return Ok(());
    }
    paste(owner, target, text, keep, cancelled, &mut original, || true)
}

#[cfg(feature = "desktop")]
pub(crate) fn paste_current(owner: usize, hwnd: usize, text: &str) -> Result<(), &'static str> {
    if foreground() != Some(hwnd) {
        return Err("injection_focus_changed");
    }
    paste(
        owner,
        Some(hwnd),
        text,
        false,
        &AtomicBool::new(false),
        &mut clipboard_sequence(),
        || true,
    )
}

#[cfg(feature = "desktop")]
pub(crate) fn paste_dictation(
    owner: usize,
    target: Option<usize>,
    text: &str,
    keep: bool,
    cancelled: &AtomicBool,
    original: &mut u32,
    valid: Option<&dyn Fn() -> bool>,
    verify: impl Fn() -> bool,
) -> Result<(), &'static str> {
    if cancelled.load(Ordering::Acquire) { return Err("cancelled"); }
    let permitted = || valid.is_none_or(|f| f());
    if !permitted() { return Err("context_expired"); }
    if target.is_none() || foreground() != target || !verify() {
        if keep && valid.is_none() { copy_checked(owner, text, cancelled, Some(*original))?; }
        return Err("injection_focus_changed");
    }
    let mut revoked = false;
    let result = paste(owner, target, text, keep, cancelled, original, || {
        // The field check may block on UI Automation. Recheck permission after it.
        if !verify() { return false; }
        revoked = !permitted();
        !revoked
    });
    // The verifier runs before SendInput. Never retry a dispatched paste.
    if revoked { Err("context_expired") } else { result }
}

#[cfg(feature = "desktop")]
pub(crate) fn paste_prompt(owner: usize, window: usize, text: &str, keep: bool,
    cancelled: &AtomicBool, verify: impl FnOnce() -> bool) -> Result<(), &'static str> {
    paste(owner, Some(window), text, keep, cancelled, &mut clipboard_sequence(), verify)
}

fn paste(
    owner: usize,
    target: Option<usize>,
    text: &str,
    keep: bool,
    cancelled: &AtomicBool,
    original: &mut u32,
    verify: impl FnOnce() -> bool,
) -> Result<(), &'static str> {
    let tag = PasteTag::new()?;
    let mut data = [
        ClipboardData::exclusion()?,
        tag.data()?,
        ClipboardData::text(text)?,
    ];
    let mut pending = RESTORE.lock().expect("restore lock");
    let clipboard = Clipboard::open(owner)?;
    check_write(cancelled, Some(*original), unsafe {
        GetClipboardSequenceNumber()
    })?;
    let previous = if pending
        .as_ref()
        .is_some_and(|restore| restore.version.matches(&clipboard))
    {
        pending.take().map(|restore| restore.previous)
    } else {
        let snapshot = clipboard.snapshot()?;
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        Some(snapshot)
    };
    if let Err(code) = clipboard.replace(&mut data) {
        if let Some(previous) = previous {
            let mut restore = Restore {
                owner,
                version: ClipboardVersion::Sequence(unsafe { GetClipboardSequenceNumber() }),
                previous,
                at: Instant::now(),
            };
            *pending = restore.replace(&clipboard).err().map(|_| restore);
        }
        return Err(code);
    }
    // Advance the retry token only while the clipboard is locked and we own
    // this write. check_write also recognizes the matching delayed restore.
    *original = clipboard_sequence();
    *pending = previous.map(|previous| Restore {
        owner,
        version: ClipboardVersion::Temporary(tag),
        previous,
        at: Instant::now() + PASTE_SETTLE + RESTORE_DELAY,
    });
    drop(clipboard);
    drop(pending);
    thread::sleep(PASTE_SETTLE);
    let result = if cancelled.load(Ordering::Acquire) {
        Err("cancelled")
    } else if foreground() != target {
        Err("injection_focus_changed")
    } else if !verify() {
        Err("focus_lost")
    } else if !Clipboard::open(owner).is_ok_and(|clipboard| clipboard.has_tag(tag)) {
        Err("clipboard_changed")
    } else if cancelled.load(Ordering::Acquire) {
        Err("cancelled")
    } else if foreground() != target {
        Err("injection_focus_changed")
    } else {
        send(&[
            key(VK_CONTROL, 0, 0),
            key(0x56, 0, 0),
            key(0x56, 0, KEYEVENTF_KEYUP),
            key(VK_CONTROL, 0, KEYEVENTF_KEYUP),
        ])
    };
    if result.is_err() {
        restore_clipboard(true);
    } else if keep {
        let mut pending = RESTORE.lock().expect("restore lock");
        if pending
            .as_ref()
            .is_some_and(|restore| matches!(restore.version, ClipboardVersion::Temporary(current) if current.id == tag.id))
        {
            *pending = None;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real input into a fresh Notepad: type a draft, swap it for the edited text, read it back.
    /// cargo test --lib live_replace_in_notepad -- --ignored
    #[test]
    #[ignore]
    #[cfg(feature = "desktop")]
    fn live_replace_in_notepad() {
        let mut child = std::process::Command::new("notepad.exe").spawn().unwrap();
        thread::sleep(Duration::from_millis(2500));
        let window = foreground();
        let flag = AtomicBool::new(false);
        assert_ne!(window, None);
        let owner = window.unwrap();
        inject(owner, window, "Prefix kept. ", OutputMode::Paste, false, &flag).unwrap();
        inject(owner, window, "helo wrld this is draft", OutputMode::Paste, false, &flag).unwrap();
        thread::sleep(Duration::from_millis(500));
        let result = replace_typed(owner, window, "helo wrld this is draft", "Hello world, this is the draft.", &flag, &|| true);
        thread::sleep(Duration::from_millis(600));
        send(&chord(u16::from(b'A'))).unwrap();
        let all = copy_selection(owner, window, false, &flag).unwrap();
        // Leave Notepad empty so nothing is restored next time.
        send(&[key(0x2E, 0, 0), key(0x2E, 0, KEYEVENTF_KEYUP)]).unwrap();
        thread::sleep(Duration::from_millis(200));
        let _ = child.kill();
        assert_eq!(result, Ok(()));
        assert_eq!(all.as_deref().map(str::trim_end), Some("Prefix kept. Hello world, this is the draft."));
    }

    #[test]
    fn draft_comparison_ignores_whitespace_changes_only() {
        assert!(same_draft("Hello world", "Hello\nworld"));
        assert!(same_draft("Hello  world ", "Hello world"));
        assert!(!same_draft("Hello word", "Hello world"));
        assert!(!same_draft("", "Hello"));
    }

    #[test]
    fn delayed_clipboard_access_rechecks_cancellation_and_ownership() {
        let cancelled = AtomicBool::new(false);
        assert_eq!(check_write(&cancelled, Some(3), 3), Ok(()));
        assert_eq!(
            check_write(&cancelled, Some(3), 4),
            Err("clipboard_changed")
        );
        *LAST_RESTORE.lock().unwrap() = Some((3, 4));
        assert_eq!(check_write(&cancelled, Some(3), 4), Ok(()));
        assert_eq!(
            check_write(&cancelled, Some(3), 5),
            Err("clipboard_changed")
        );
        assert_eq!(
            check_write(&cancelled, Some(2), 4),
            Err("clipboard_changed")
        );
        *LAST_RESTORE.lock().unwrap() = None;
        cancelled.store(true, Ordering::Release);
        for expected in [None, Some(3), Some(4)] {
            assert_eq!(check_write(&cancelled, expected, 3), Err("cancelled"));
        }
    }

    #[test]
    fn types_each_unicode_character_separately() {
        let mut calls = Vec::new();
        type_text("A\u{044f}\u{1f642}", |keys| {
            calls.push(
                keys.iter()
                    .map(|input| {
                        assert_eq!(input.r#type, INPUT_KEYBOARD);
                        let key = unsafe { input.Anonymous.ki };
                        assert_eq!(key.wVk, 0);
                        (key.wScan, key.dwFlags)
                    })
                    .collect::<Vec<_>>(),
            );
            Ok(())
        })
        .unwrap();

        let down = KEYEVENTF_UNICODE;
        let up = down | KEYEVENTF_KEYUP;
        assert_eq!(
            calls,
            vec![
                vec![(0x41, down), (0x41, up)],
                vec![(0x044f, down), (0x044f, up)],
                vec![(0xd83d, down), (0xd83d, up), (0xde42, down), (0xde42, up)],
            ]
        );
    }

    #[test]
    fn stops_typing_on_first_failed_character() {
        for error in ["cancelled", "injection_focus_changed", ERROR] {
            let mut attempts = 0;
            let result = type_text("abc", |_| {
                attempts += 1;
                if attempts == 2 {
                    return Err(error);
                }
                Ok(())
            });
            assert_eq!(result, Err(error));
            assert_eq!(attempts, 2);
        }
    }
}
