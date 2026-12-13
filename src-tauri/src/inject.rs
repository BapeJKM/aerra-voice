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
            SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
            VK_CONTROL,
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
    let original = unsafe { GetClipboardSequenceNumber() };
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
    paste(owner, target, text, keep, cancelled, original)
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
        unsafe { GetClipboardSequenceNumber() },
    )
}

fn paste(
    owner: usize,
    target: Option<usize>,
    text: &str,
    keep: bool,
    cancelled: &AtomicBool,
    original: u32,
) -> Result<(), &'static str> {
    let tag = PasteTag::new()?;
    let mut data = [
        ClipboardData::exclusion()?,
        tag.data()?,
        ClipboardData::text(text)?,
    ];
    let mut pending = RESTORE.lock().expect("restore lock");
    let clipboard = Clipboard::open(owner)?;
    check_write(cancelled, Some(original), unsafe {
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
