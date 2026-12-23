//! Per-program audio for captions on Windows. Lists programs that own an audio session and
//! captures exactly one process tree through process loopback. It never opens a microphone,
//! never captures other programs and never falls back to the whole output device.
use crate::audio::{Resampler, SAMPLE_RATE};
use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    ffi::c_void,
    mem::{self, ManuallyDrop},
    path::Path,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use windows::{
    core::{IUnknown, Interface, Ref, GUID, HRESULT},
    Win32::{
        Foundation::{E_FAIL, HANDLE as ComHandle},
        Media::Audio::{
            eRender, ActivateAudioInterfaceAsync, AudioSessionStateActive,
            AudioSessionStateExpired, IActivateAudioInterfaceAsyncOperation,
            IActivateAudioInterfaceCompletionHandler,
            IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
            IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
            AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
            AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
            DEVICE_STATE_ACTIVE, PROCESS_LOOPBACK_MODE, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, StructuredStorage::PROPVARIANT,
                BLOB, CLSCTX_ALL, COINIT_MULTITHREADED,
            },
            Variant::VT_BLOB,
        },
    },
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
    Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    },
    Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            CreateEventW, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
            WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE,
        },
    },
    UI::WindowsAndMessaging::{
        DestroyIcon, EnumChildWindows, EnumWindows, GetIconInfo, GetWindow, GetWindowLongW, GetWindowTextLengthW,
        GetWindowThreadProcessId, IsWindowVisible, PrivateExtractIconsW, GWL_EXSTYLE, GW_OWNER,
        ICONINFO, WS_EX_TOOLWINDOW,
    },
};

type Result<T> = std::result::Result<T, &'static str>;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const ICON: i32 = 32;
const LIMIT: usize = crate::audio::CAPTION_QUEUE_LIMIT;
const BROWSERS: [&str; 9] = [
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "browser.exe",
    "arc.exe",
];

#[derive(Clone, Debug, Serialize)]
pub struct App {
    pub id: String,
    /// File name in lower case. It still names the program after a restart.
    pub exe: String,
    pub name: String,
    pub browser: bool,
    pub audible: bool,
    pub icon: Option<String>,
}

struct Owned(HANDLE);

impl Owned {
    fn open(pid: u32, access: u32) -> Option<Self> {
        let handle = unsafe { OpenProcess(access, 0, pid) };
        (!handle.is_null()).then_some(Self(handle))
    }

    fn started(&self) -> Option<u64> {
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        let ok = unsafe { GetProcessTimes(self.0, created, exited, kernel, user) };
        (ok != 0)
            .then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
    }

    fn image(&self) -> Option<Vec<u16>> {
        let mut path = vec![0u16; 32_768];
        let mut len = path.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(self.0, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len)
        };
        if ok == 0 || len == 0 {
            return None;
        }
        path.truncate(len as usize);
        path.push(0);
        Some(path)
    }

    fn exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

// SAFETY: a process or event handle may be used and closed from any thread.
unsafe impl Send for Owned {}

struct Apartment(bool);

impl Apartment {
    fn enter() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct Process {
    parent: u32,
    exe: String,
}

fn processes() -> HashMap<u32, Process> {
    let mut table = HashMap::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return table;
        }
        let snapshot = Owned(snapshot);
        let mut entry: PROCESSENTRY32W = mem::zeroed();
        entry.dwSize = mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot.0, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(260);
            table.insert(
                entry.th32ProcessID,
                Process {
                    parent: entry.th32ParentProcessID,
                    exe: String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase(),
                },
            );
            more = Process32NextW(snapshot.0, &mut entry) != 0;
        }
    }
    table
}

fn started(pid: u32) -> Option<u64> {
    Owned::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?.started()
}

/// Walks up while the parent is the same program and really started first (process IDs are
/// reused, so a stale parent ID can name an unrelated process).
fn ancestors(
    pid: u32,
    table: &HashMap<u32, Process>,
    same_program: bool,
    started: &impl Fn(u32) -> Option<u64>,
) -> Vec<u32> {
    let mut chain = vec![pid];
    let Some(mut start) = started(pid) else {
        return chain;
    };
    let mut current = pid;
    while chain.len() < 64 {
        let Some(process) = table.get(&current) else {
            break;
        };
        let parent = process.parent;
        let Some(next) = table.get(&parent) else {
            break;
        };
        if parent == 0 || parent == current || (same_program && next.exe != process.exe) {
            break;
        }
        match started(parent) {
            Some(parent_start) if parent_start <= start => start = parent_start,
            _ => break,
        }
        chain.push(parent);
        current = parent;
    }
    chain
}

/// Aerra Voice and its WebView never caption themselves. A program Aerra Voice merely
/// launched, such as a browser opened from a link, is still listed.
fn is_own(
    pid: u32,
    own: u32,
    table: &HashMap<u32, Process>,
    started: &impl Fn(u32) -> Option<u64>,
) -> bool {
    let own_exe = table.get(&own).map(|p| p.exe.as_str()).unwrap_or_default();
    let chain = ancestors(pid, table, false, started);
    let Some(depth) = chain.iter().position(|&p| p == own) else {
        return false;
    };
    chain[..depth].iter().all(|p| {
        table
            .get(p)
            .is_some_and(|p| p.exe == own_exe || p.exe == "msedgewebview2.exe")
    })
}

/// Process IDs with a live audio session on an active output, and whether one is playing.
fn session_owners() -> windows::core::Result<HashMap<u32, bool>> {
    let mut owners = HashMap::new();
    each_session(|pid, playing, _| *owners.entry(pid).or_default() |= playing)?;
    Ok(owners)
}

/// Whether everything `tree` plays now (without a tree: everything but this app) is muted in the
/// Windows mixer. The capture then gets digital silence, whatever the program says.
fn muted(tree: Option<u32>) -> bool {
    let mut playing = Vec::new();
    let _apartment = Apartment::enter();
    let listed = each_session(|pid, active, control| {
        if active {
            let silent = control.cast::<ISimpleAudioVolume>().is_ok_and(|volume| unsafe {
                volume.GetMute().is_ok_and(|on| on.as_bool()) || volume.GetMasterVolume().is_ok_and(|level| level == 0.0)
            });
            playing.push((pid, silent));
        }
    });
    if listed.is_err() || !playing.iter().any(|(_, silent)| *silent) {
        return false;
    }
    all_muted(&playing, tree, std::process::id(), &processes(), &started)
}

fn all_muted(
    playing: &[(u32, bool)],
    tree: Option<u32>,
    own: u32,
    table: &HashMap<u32, Process>,
    started: &impl Fn(u32) -> Option<u64>,
) -> bool {
    let mut heard = playing.iter().filter(|(pid, _)| {
        let inside = |root| ancestors(*pid, table, false, started).contains(&root);
        tree.map_or_else(|| !inside(own), inside)
    }).peekable();
    heard.peek().is_some() && heard.all(|(_, silent)| *silent)
}

/// Visits every live audio session of a program: its process, whether it plays, its controls.
fn each_session(mut visit: impl FnMut(u32, bool, &IAudioSessionControl2)) -> windows::core::Result<()> {
    let _apartment = Apartment::enter();
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let endpoints = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for index in 0..endpoints.GetCount()? {
            let Ok(endpoint) = endpoints.Item(index) else {
                continue;
            };
            let Ok(manager) = endpoint.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            for index in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(session) = sessions.GetSession(index) else {
                    continue;
                };
                let Ok(control) = session.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let state = session.GetState().unwrap_or(AudioSessionStateExpired);
                let Ok(pid) = control.GetProcessId() else {
                    continue;
                };
                if pid == 0
                    || state == AudioSessionStateExpired
                    || control.IsSystemSoundsSession().0 == 0
                {
                    continue;
                }
                visit(pid, state == AudioSessionStateActive, &control);
            }
        }
    }
    Ok(())
}

/// Windows shell processes own windows but are not programs a user would caption.
const SHELL: [&str; 8] = [
    "explorer.exe",
    "applicationframehost.exe",
    "textinputhost.exe",
    "shellexperiencehost.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "lockapp.exe",
    "systemsettings.exe",
];

/// Processes that own a visible, uncloaked, unowned top-level window with a title: the
/// programs on the taskbar, so one can be chosen before it plays anything.
fn window_owners() -> Vec<u32> {
    unsafe extern "system" fn visit(hwnd: *mut c_void, found: isize) -> i32 {
        let found = &mut *(found as *mut Vec<u32>);
        let mut cloaked = 0u32;
        let tool = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
        let hidden = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            4,
        ) == 0
            && cloaked != 0;
        if IsWindowVisible(hwnd) != 0
            && GetWindow(hwnd, GW_OWNER).is_null()
            && GetWindowTextLengthW(hwnd) > 0
            && !tool
            && !hidden
        {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 && !found.contains(&pid) {
                found.push(pid);
            }
        }
        1
    }
    let mut found: Vec<u32> = Vec::new();
    unsafe { EnumWindows(Some(visit), &mut found as *mut Vec<u32> as isize) };
    found
}

pub fn list() -> Result<Vec<App>> {
    // A program without an audio session can still be listed from its window.
    let owners = session_owners().unwrap_or_default();
    let table = processes();
    let own = std::process::id();
    let mut roots: HashMap<u32, bool> = HashMap::new();
    let windows = window_owners().into_iter().filter(|pid| {
        table
            .get(pid)
            .is_some_and(|p| !SHELL.contains(&p.exe.as_str()))
    });
    let silent = windows
        .filter(|pid| !owners.contains_key(pid))
        .map(|pid| (pid, false));
    let own_exe = table.get(&own).map(|p| p.exe.clone()).unwrap_or_default();
    for (pid, audible) in owners.clone().into_iter().chain(silent.collect::<Vec<_>>()) {
        // Another copy of Aerra Voice (installed and preview builds) is not a source either.
        if is_own(pid, own, &table, &started)
            || (!own_exe.is_empty() && table.get(&pid).is_some_and(|p| p.exe == own_exe))
        {
            continue;
        }
        let root = *ancestors(pid, &table, true, &started)
            .last()
            .unwrap_or(&pid);
        *roots.entry(root).or_default() |= audible;
    }
    let mut apps: Vec<App> = roots
        .into_iter()
        .filter_map(|(pid, audible)| describe(pid, audible, &table))
        .collect();
    apps.sort_by(|a, b| {
        b.audible
            .cmp(&a.audible)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(apps)
}

/// What captions started by the shortcut listen to.
pub enum Front {
    Program(App),
    /// The desktop, the taskbar and Aerra Voice itself have no sound of their own to caption.
    Computer,
    /// The program closed before it could be named.
    Gone,
}

/// The program that owns the window, as the same entry `list` would give for it.
pub fn in_front(window: Option<usize>) -> Front {
    let Some(window) = window else { return Front::Computer };
    let table = processes();
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window as _, &mut pid) };
    // Store apps draw inside a window of the system. Their own process owns a child of it.
    if table.get(&pid).is_some_and(|p| p.exe == "applicationframehost.exe") {
        unsafe extern "system" fn visit(hwnd: *mut c_void, found: isize) -> i32 {
            let found = &mut *(found as *mut (u32, u32));
            GetWindowThreadProcessId(hwnd, &mut found.1);
            i32::from(found.1 == found.0)
        }
        let mut found = (pid, pid);
        unsafe { EnumChildWindows(window as _, Some(visit), &mut found as *mut (u32, u32) as isize) };
        pid = found.1;
    }
    match front_root(pid, std::process::id(), &table, &started) {
        Some(root) => describe(root, false, &table).map_or(Front::Gone, Front::Program),
        None => Front::Computer,
    }
}

/// The root process of the program that owns a window. None for Windows itself and Aerra Voice.
fn front_root(
    pid: u32,
    own: u32,
    table: &HashMap<u32, Process>,
    started: &impl Fn(u32) -> Option<u64>,
) -> Option<u32> {
    let exe = table.get(&pid)?.exe.as_str();
    let ours = is_own(pid, own, table, started) || table.get(&own).is_some_and(|p| p.exe == exe);
    if ours || SHELL.contains(&exe) {
        return None;
    }
    ancestors(pid, table, true, started).last().copied()
}

fn describe(pid: u32, audible: bool, table: &HashMap<u32, Process>) -> Option<App> {
    let process = Owned::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let start = process.started()?;
    let path = process.image()?;
    let exe = table.get(&pid).map(|p| p.exe.clone()).unwrap_or_default();
    let stem = Path::new(&String::from_utf16_lossy(&path[..path.len() - 1]))
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // The picker refreshes every few seconds. Read each program file's name and icon once.
    static SEEN: Mutex<Option<HashMap<Vec<u16>, (String, Option<String>)>>> = Mutex::new(None);
    let cached = SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .get(&path)
        .cloned();
    let (name, icon) = match cached {
        Some(found) => found,
        None => {
            // Read outside the lock. Cache only a complete result, so a file that was briefly
            // unreadable (an update in progress) is read again on the next refresh.
            let description = file_description(&path);
            let image = icon(&path);
            let complete = description.is_some() && image.is_some();
            let found: (String, Option<String>) = (
                description.unwrap_or(stem).chars().take(80).collect(),
                image,
            );
            if complete {
                SEEN.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_or_insert_with(HashMap::new)
                    .insert(path.clone(), found.clone());
            }
            found
        }
    };
    if name.trim().is_empty() {
        return None;
    }
    Some(App {
        id: format!("{pid}:{start}"),
        name,
        browser: BROWSERS.contains(&exe.as_str()),
        exe,
        audible,
        icon,
    })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn file_description(path: &[u16]) -> Option<String> {
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, block.as_mut_ptr().cast()) == 0 {
            return None;
        }
        // Binary values report their length in bytes, strings in UTF-16 units.
        let query = |key: &str| -> Option<(*const u8, usize)> {
            let mut value: *mut c_void = ptr::null_mut();
            let mut len = 0u32;
            let key = wide(key);
            let ok = VerQueryValueW(block.as_ptr().cast(), key.as_ptr(), &mut value, &mut len);
            (ok != 0 && !value.is_null() && len > 0).then_some((value as *const u8, len as usize))
        };
        let mut languages: Vec<String> = Vec::new();
        if let Some((pairs, bytes)) = query("\\VarFileInfo\\Translation") {
            for index in 0..bytes / 4 {
                let [language, page] = ptr::read_unaligned(pairs.add(index * 4) as *const [u16; 2]);
                languages.push(format!("{language:04x}{page:04x}"));
            }
        }
        languages.extend(["040904b0", "040904e4", "000004b0"].map(String::from));
        languages.into_iter().find_map(|language| {
            let (text, units) = query(&format!("\\StringFileInfo\\{language}\\FileDescription"))?;
            let text: Vec<u16> = (0..units)
                .map(|i| ptr::read_unaligned((text as *const u16).add(i)))
                .collect();
            let text = String::from_utf16_lossy(&text);
            let text = text.trim_end_matches('\0').trim();
            (!text.is_empty()).then(|| text.to_string())
        })
    }
}

fn icon(path: &[u16]) -> Option<String> {
    unsafe {
        let mut handle = ptr::null_mut();
        let mut id = 0u32;
        let found = PrivateExtractIconsW(path.as_ptr(), 0, ICON, ICON, &mut handle, &mut id, 1, 0);
        if found == 0 || found == u32::MAX || handle.is_null() {
            return None;
        }
        let png = icon_png(handle);
        DestroyIcon(handle);
        png
    }
}

unsafe fn bitmap_pixels(bitmap: *mut c_void) -> Option<Vec<u8>> {
    // GetDIBits writes rows of the bitmap's own width. Accept only the requested size.
    let mut size: BITMAP = mem::zeroed();
    let read = GetObjectW(
        bitmap,
        mem::size_of::<BITMAP>() as i32,
        (&mut size as *mut BITMAP).cast(),
    );
    if read == 0 || size.bmWidth != ICON || size.bmHeight != ICON {
        return None;
    }
    let dc = CreateCompatibleDC(ptr::null_mut());
    if dc.is_null() {
        return None;
    }
    let mut info: BITMAPINFO = mem::zeroed();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: ICON,
        biHeight: -ICON,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..mem::zeroed()
    };
    let mut pixels = vec![0u8; (ICON * ICON * 4) as usize];
    let lines = GetDIBits(
        dc,
        bitmap,
        0,
        ICON as u32,
        pixels.as_mut_ptr().cast(),
        &mut info,
        DIB_RGB_COLORS,
    );
    DeleteDC(dc);
    (lines == ICON).then_some(pixels)
}

unsafe fn icon_png(handle: *mut c_void) -> Option<String> {
    let mut info: ICONINFO = mem::zeroed();
    if GetIconInfo(handle, &mut info) == 0 {
        return None;
    }
    let color = (!info.hbmColor.is_null())
        .then(|| bitmap_pixels(info.hbmColor))
        .flatten();
    let mask = (!info.hbmMask.is_null())
        .then(|| bitmap_pixels(info.hbmMask))
        .flatten();
    for bitmap in [info.hbmColor, info.hbmMask] {
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
    }
    let mut pixels = color?;
    // Older icons carry no alpha channel. Their mask marks transparent pixels in white.
    if pixels.chunks_exact(4).all(|p| p[3] == 0) {
        let mask = mask?;
        for (pixel, mask) in pixels.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
            pixel[3] = if mask[0] == 0 { 255 } else { 0 };
        }
    }
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, ICON as u32, ICON as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&pixels).ok()?;
    }
    Some(format!(
        "data:image/png;base64,{}",
        BASE64_STANDARD.encode(png)
    ))
}

fn parse_id(id: &str) -> Option<(u32, u64)> {
    let (pid, start) = id.split_once(':')?;
    let pid = pid.parse().ok().filter(|&pid| pid != 0)?;
    Some((pid, start.parse().ok()?))
}

#[derive(Default)]
struct Queue {
    samples: VecDeque<f32>,
    error: Option<&'static str>,
}

impl Queue {
    fn push(&mut self, samples: Vec<f32>) {
        if self.error.is_some() {
            return;
        }
        self.samples.extend(samples);
        if self.samples.len() > LIMIT {
            self.samples.clear();
            self.error = Some("caption_overrun");
        }
    }

    fn fail(&mut self, code: &'static str) {
        self.error.get_or_insert(code);
    }

    fn take(&mut self) -> Result<Vec<f32>> {
        match self.error {
            Some(code) => Err(code),
            None => Ok(self.samples.drain(..).collect()),
        }
    }
}

/// Audio of one program tree as 16 kHz mono f32, in a bounded queue owned by the caller.
pub(crate) struct AppInput {
    /// Root process of the captured program, None for the computer's sound.
    tree: Option<u32>,
    queue: Arc<Mutex<Queue>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AppInput {
    /// Returns within about 50 ms of `cancelled` being set, also while Windows is still
    /// activating the capture.
    pub(crate) fn open(id: &str, cancelled: Arc<AtomicBool>) -> Result<Self> {
        let (pid, start) = parse_id(id).ok_or("app_closed")?;
        if pid == std::process::id() {
            return Err("app_closed");
        }
        let process = Owned::open(pid, PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION)
            .ok_or("app_closed")?;
        // A different start time is a reused process ID or a restarted program.
        if process.started() != Some(start) || process.exited() {
            return Err("app_closed");
        }
        Self::start(Target::Tree(pid, process), cancelled)
    }

    /// Everything the computer plays except this app's own process tree.
    pub(crate) fn open_system(cancelled: Arc<AtomicBool>) -> Result<Self> {
        Self::start(Target::AllBut(std::process::id()), cancelled)
    }

    fn start(target: Target, cancelled: Arc<AtomicBool>) -> Result<Self> {
        let tree = match &target {
            Target::Tree(pid, _) => Some(*pid),
            Target::AllBut(_) => None,
        };
        let queue = Arc::new(Mutex::new(Queue::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, started) = mpsc::sync_channel(1);
        let thread = {
            let (queue, stop, cancelled) = (queue.clone(), stop.clone(), cancelled.clone());
            let halted = move || stop.load(Ordering::Acquire) || cancelled.load(Ordering::Acquire);
            thread::spawn(move || capture(target, &queue, &halted, ready))
        };
        let mut input = Self {
            tree,
            queue,
            stop,
            thread: Some(thread),
        };
        match wait(&started, Duration::from_secs(5), &|| {
            cancelled.load(Ordering::Acquire)
        }) {
            Some(Ok(())) => Ok(input),
            Some(Err(code)) => Err(code),
            None => {
                input.close();
                Err(if cancelled.load(Ordering::Acquire) {
                    "cancelled"
                } else {
                    "app_capture_unavailable"
                })
            }
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        match self
            .queue
            .lock()
            .map_err(|_| "app_capture_unavailable")?
            .error
        {
            Some(code) => Err(code),
            None => Ok(()),
        }
    }

    pub(crate) fn muted(&self) -> bool {
        muted(self.tree)
    }

    pub(crate) fn read(&self) -> Result<Vec<f32>> {
        self.queue
            .lock()
            .map_err(|_| "app_capture_unavailable")?
            .take()
    }

    fn close(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for AppInput {
    fn drop(&mut self) {
        self.close();
    }
}

#[windows_core::implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

/// Waits in short slices so a stop request is never held behind a slow Windows call.
fn wait<T>(rx: &mpsc::Receiver<T>, limit: Duration, halted: &dyn Fn() -> bool) -> Option<T> {
    let slice = Duration::from_millis(50);
    let mut waited = Duration::ZERO;
    while waited < limit && !halted() {
        match rx.recv_timeout(slice) {
            Ok(value) => return Some(value),
            Err(mpsc::RecvTimeoutError::Timeout) => waited += slice,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
    None
}

/// What a capture hears: one program tree, or every program but one tree (this app).
enum Target {
    Tree(u32, Owned),
    AllBut(u32),
}

impl Target {
    fn loopback(&self) -> (u32, PROCESS_LOOPBACK_MODE) {
        match self {
            Self::Tree(pid, _) => (*pid, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE),
            Self::AllBut(pid) => (*pid, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE),
        }
    }

    /// The captured program exited; the computer's sound never does.
    fn exited(&self) -> bool {
        matches!(self, Self::Tree(_, process) if process.exited())
    }
}

fn loopback_client(
    (pid, mode): (u32, PROCESS_LOOPBACK_MODE),
    halted: &dyn Fn() -> bool,
) -> windows::core::Result<IAudioClient> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: mode,
            },
        },
    };
    let mut variant = PROPVARIANT::default();
    unsafe {
        // The blob borrows `params`, which outlives the call. Nothing here frees the variant.
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB {
            cbSize: mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: &params as *const _ as *mut u8,
        };
    }
    let variant = ManuallyDrop::new(variant);
    let (done, finished) = mpsc::sync_channel(1);
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(done).into();
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*variant),
            &handler,
        )?;
        wait(&finished, Duration::from_secs(4), halted)
            .ok_or(windows::core::Error::from(E_FAIL))?;
        let mut result = HRESULT(0);
        let mut activated: Option<IUnknown> = None;
        operation.GetActivateResult(&mut result, &mut activated)?;
        result.ok()?;
        activated.ok_or(windows::core::Error::from(E_FAIL))?.cast()
    }
}

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: Owned,
    channels: usize,
    resampler: Option<Resampler>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn open_stream(target: &Target, halted: &dyn Fn() -> bool) -> windows::core::Result<Stream> {
    // Ask Windows for the recognizer's own format first. Mix it down here only if refused.
    let mut last = windows::core::Error::from(E_FAIL);
    for (rate, channels) in [(SAMPLE_RATE, 1u16), (48_000, 2)] {
        if halted() {
            break;
        }
        let client = loopback_client(target.loopback(), halted)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * u32::from(channels) * 4,
            nBlockAlign: channels * 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // The capture is an audio session of Aerra Voice, and its mixer volume scales what is heard.
        // A new session never starts with a volume that Windows remembered for the app.
        let session = GUID::from_u128(uuid::Uuid::new_v4().as_u128());
        if let Err(error) = unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, Some(&session))
        } {
            last = error;
            continue;
        }
        let event = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        if event.is_null() {
            return Err(E_FAIL.into());
        }
        let event = Owned(event);
        unsafe {
            client.SetEventHandle(ComHandle(event.0))?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            return Ok(Stream {
                client,
                capture,
                event,
                channels: channels.into(),
                resampler: (rate != SAMPLE_RATE).then(|| Resampler::new(rate)),
            });
        }
    }
    Err(last)
}

impl Stream {
    fn drain(&mut self, queue: &Mutex<Queue>) -> windows::core::Result<()> {
        unsafe {
            loop {
                let frames = self.capture.GetNextPacketSize()?;
                if frames == 0 {
                    return Ok(());
                }
                let mut data = ptr::null_mut();
                let mut count = 0u32;
                let mut flags = 0u32;
                self.capture
                    .GetBuffer(&mut data, &mut count, &mut flags, None, None)?;
                let len = count as usize * self.channels;
                let interleaved: Vec<f32> =
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        vec![0.0; len]
                    } else {
                        std::slice::from_raw_parts(data as *const f32, len).to_vec()
                    };
                self.capture.ReleaseBuffer(count)?;
                let mono = interleaved
                    .chunks_exact(self.channels)
                    .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32);
                let samples = match &mut self.resampler {
                    Some(resampler) => resampler.push(mono),
                    None => mono
                        .map(|s| {
                            if s.is_finite() {
                                s.clamp(-1.0, 1.0)
                            } else {
                                0.0
                            }
                        })
                        .collect(),
                };
                if let Ok(mut queue) = queue.lock() {
                    queue.push(samples);
                }
            }
        }
    }
}

fn capture(
    target: Target,
    queue: &Mutex<Queue>,
    halted: &dyn Fn() -> bool,
    ready: mpsc::SyncSender<Result<()>>,
) {
    let _apartment = Apartment::enter();
    let mut stream = match open_stream(&target, halted) {
        Ok(stream) => stream,
        Err(_) => {
            let _ = ready.send(Err("app_capture_unavailable"));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    while !halted() {
        if target.exited() {
            if let Ok(mut queue) = queue.lock() {
                queue.fail("app_closed");
            }
            return;
        }
        unsafe { WaitForSingleObject(stream.event.0, 100) };
        if stream.drain(queue).is_err() {
            if let Ok(mut queue) = queue.lock() {
                queue.fail(if target.exited() {
                    "app_closed"
                } else {
                    "app_capture_unavailable"
                });
            }
            return;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows::Win32::Media::Audio::IAudioRenderClient;

    #[test]
    fn app_ids_name_one_process_start() {
        assert_eq!(parse_id("1234:133"), Some((1234, 133)));
        for bad in ["", "0:5", "12", "x:1", "12:", "12:-1"] {
            assert_eq!(parse_id(bad), None, "{bad}");
        }
        assert!(matches!(
            AppInput::open("0:1", Arc::default()),
            Err("app_closed")
        ));
        let own = format!(
            "{}:{}",
            std::process::id(),
            started(std::process::id()).unwrap()
        );
        assert!(matches!(
            AppInput::open(&own, Arc::default()),
            Err("app_closed")
        ));
        // The right process ID with a different start time is a reused or restarted process.
        let stale = format!("{}:1", std::process::id());
        assert!(matches!(
            AppInput::open(&stale, Arc::default()),
            Err("app_closed")
        ));
    }

    #[test]
    fn startup_waits_end_soon_after_a_stop_request() {
        let (_keep, rx) = mpsc::sync_channel::<()>(1);
        let started = std::time::Instant::now();
        let flag = AtomicBool::new(false);
        let halted = || {
            // Stop arrives during the wait, as when the user presses Stop while Windows
            // is still activating the capture.
            if started.elapsed() > Duration::from_millis(120) {
                flag.store(true, Ordering::Release);
            }
            flag.load(Ordering::Acquire)
        };
        assert!(wait(&rx, Duration::from_secs(5), &halted).is_none());
        assert!(started.elapsed() < Duration::from_millis(400));
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(7).unwrap();
        assert_eq!(wait(&rx, Duration::from_secs(5), &|| false), Some(7));
    }

    #[test]
    fn app_queue_is_bounded_and_errors_are_terminal() {
        let mut queue = Queue::default();
        queue.push(vec![0.25; 10]);
        assert_eq!(queue.take().unwrap().len(), 10);
        assert!(queue.take().unwrap().is_empty());
        queue.push(vec![0.0; LIMIT + 1]);
        assert_eq!(queue.take(), Err("caption_overrun"));
        queue.push(vec![0.0; 4]);
        queue.fail("app_closed");
        assert_eq!(queue.take(), Err("caption_overrun"));
        let mut closed = Queue::default();
        closed.fail("app_closed");
        closed.fail("app_capture_unavailable");
        assert_eq!(closed.take(), Err("app_closed"));
    }

    /// A quiet ffplay instance that is killed when the test ends, also on panic.
    pub(crate) struct Player(std::process::Child);

    impl Player {
        pub(crate) fn spawn(input: &[&str]) -> Self {
            use std::os::windows::process::CommandExt;
            let child = std::process::Command::new("ffplay")
                .args(["-nodisp", "-loglevel", "quiet", "-volume", "20"])
                .args(input)
                .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
                .spawn()
                .expect("ffplay on PATH");
            Self(child)
        }

        /// The list entry of this player, once Windows reports its audio session.
        pub(crate) fn app(&self) -> App {
            let prefix = format!("{}:", self.0.id());
            for _ in 0..50 {
                if let Some(app) = list()
                    .unwrap()
                    .into_iter()
                    .find(|a| a.id.starts_with(&prefix))
                {
                    return app;
                }
                thread::sleep(Duration::from_millis(100));
            }
            panic!("no audio session for the test player");
        }

        pub(crate) fn kill(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            self.kill();
        }
    }

    fn power(samples: &[f32], frequency: f32) -> f32 {
        // Goertzel filter: the energy of one frequency in the captured block.
        let k = 2.0 * (2.0 * std::f32::consts::PI * frequency / SAMPLE_RATE as f32).cos();
        let (mut a, mut b) = (0.0f32, 0.0f32);
        for &x in samples {
            let next = x + k * a - b;
            b = a;
            a = next;
        }
        (a * a + b * b - k * a * b) / samples.len() as f32
    }

    fn record(input: &AppInput, millis: u64) -> Vec<f32> {
        let mut audio = Vec::new();
        for _ in 0..millis / 50 {
            thread::sleep(Duration::from_millis(50));
            audio.extend(input.read().unwrap());
        }
        audio
    }

    #[test]
    #[ignore = "plays two quiet tones through ffplay and captures one program"]
    fn app_capture_hears_only_the_chosen_program_and_stops_when_it_exits() {
        let mut low = Player::spawn(&["-f", "lavfi", "-i", "sine=frequency=440:duration=30"]);
        let high = Player::spawn(&["-f", "lavfi", "-i", "sine=frequency=1000:duration=30"]);
        let (low_app, high_app) = (low.app(), high.app());
        assert!(low_app.audible && high_app.audible);
        assert_ne!(low_app.id, high_app.id);
        for (app, wanted, other) in [(&low_app, 440.0, 1000.0), (&high_app, 1000.0, 440.0)] {
            let input = AppInput::open(&app.id, Arc::default()).unwrap();
            let audio = record(&input, 1500);
            assert!(
                audio.len() > SAMPLE_RATE as usize,
                "only {} samples",
                audio.len()
            );
            let (wanted, other) = (power(&audio, wanted), power(&audio, other));
            assert!(wanted > 1e-4, "no tone from the chosen program: {wanted}");
            assert!(
                other < wanted / 1000.0,
                "the other program leaked: {other} vs {wanted}"
            );
        }
        let input = AppInput::open(&low_app.id, Arc::default()).unwrap();
        record(&input, 300);
        low.kill();
        let closed = (0..40).find_map(|_| {
            thread::sleep(Duration::from_millis(50));
            input.read().err()
        });
        assert_eq!(closed, Some("app_closed"));
        assert!(matches!(
            AppInput::open(&low_app.id, Arc::default()),
            Err("app_closed")
        ));
    }

    #[test]
    fn process_trees_follow_the_same_program_and_skip_only_aerra_voice() {
        let process = |parent: u32, exe: &str| Process {
            parent,
            exe: exe.into(),
        };
        let table = HashMap::from([
            (1, process(0, "explorer.exe")),
            (10, process(1, "aerra-voice.exe")),
            (11, process(10, "msedgewebview2.exe")),
            (12, process(11, "msedgewebview2.exe")),
            (20, process(10, "chrome.exe")),
            (21, process(20, "chrome.exe")),
            (30, process(1, "discord.exe")),
            (31, process(30, "discord.exe")),
            // A stale parent ID: 40 started before its "parent" 41 and is unrelated.
            (40, process(41, "discord.exe")),
            (41, process(1, "discord.exe")),
        ]);
        let started = |pid: u32| Some(if pid == 40 { 5 } else { u64::from(pid) });
        assert!(is_own(10, 10, &table, &started));
        assert!(is_own(12, 10, &table, &started));
        // A browser that Aerra Voice opened from a link is still the user's program.
        assert!(!is_own(21, 10, &table, &started));
        assert!(!is_own(31, 10, &table, &started));
        assert_eq!(ancestors(21, &table, true, &started), [21, 20]);
        assert_eq!(ancestors(31, &table, true, &started), [31, 30]);
        assert_eq!(ancestors(40, &table, true, &started), [40]);
        assert_eq!(ancestors(12, &table, false, &started), [12, 11, 10, 1]);
    }

    #[test]
    fn the_window_in_front_names_its_program_or_the_computer() {
        let process = |parent: u32, exe: &str| Process { parent, exe: exe.into() };
        let table = HashMap::from([
            (1, process(0, "explorer.exe")),
            (2, process(0, "applicationframehost.exe")),
            (10, process(1, "aerra-voice.exe")),
            (11, process(10, "msedgewebview2.exe")),
            (15, process(1, "aerra-voice.exe")),
            (20, process(1, "chrome.exe")),
            (21, process(20, "chrome.exe")),
            (30, process(1, "vlc.exe")),
        ]);
        let started = |pid: u32| Some(u64::from(pid));
        let front = |pid| front_root(pid, 10, &table, &started);
        // Every browser window belongs to one root: all its tabs are heard.
        assert_eq!((front(20), front(21), front(30)), (Some(20), Some(20), Some(30)));
        // Desktop, taskbar, an empty store frame, Aerra Voice with its pages and another copy of it.
        for pid in [1, 2, 10, 11, 15, 999] { assert_eq!(front(pid), None, "{pid}"); }
        assert!(matches!(in_front(None), Front::Computer));
    }

    #[test]
    fn a_program_counts_as_muted_only_when_all_it_plays_is_muted() {
        let process = |parent: u32, exe: &str| Process { parent, exe: exe.into() };
        let table = HashMap::from([
            (10, process(1, "aerra-voice.exe")),
            (20, process(1, "chrome.exe")),
            (21, process(20, "chrome.exe")),
            (30, process(1, "vlc.exe")),
        ]);
        let started = |pid: u32| Some(u64::from(pid));
        let muted = |playing: &[(u32, bool)], tree| all_muted(playing, tree, 10, &table, &started);
        assert!(muted(&[(21, true), (30, false)], Some(20)));
        assert!(!muted(&[(20, false), (21, true)], Some(20)));
        // It plays nothing: captions simply wait.
        assert!(!muted(&[(30, true)], Some(20)));
        assert!(!muted(&[(21, true), (30, false)], None));
        assert!(muted(&[(21, true), (30, true), (10, false)], None));
    }

    #[test]
    #[ignore = "plays a speech clip through ffplay two seconds after capture starts"]
    fn capture_started_before_a_program_plays_receives_its_later_audio() {
        use std::os::windows::process::CommandExt;
        let clip = std::env::var("AERRA_SPEECH_EN_WAV").unwrap();
        // A silent parent that starts playing through a child later, like a browser tab.
        let mut parent = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command"])
            .arg(format!(
                "Start-Sleep 3; ffplay -nodisp -autoexit -loglevel quiet -volume 20 '{clip}'"
            ))
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(500));
        let pid = parent.id();
        let id = format!("{pid}:{}", started(pid).unwrap());
        let input = AppInput::open(&id, Arc::default()).unwrap();
        let before = record(&input, 1500);
        let after = record(&input, 4000);
        let _ = parent.kill();
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .output();
        let loud = |a: &[f32]| a.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        eprintln!("before peak {} after peak {}", loud(&before), loud(&after));
        assert!(loud(&before) < 0.001, "audio before the program played");
        assert!(
            loud(&after) > 0.01,
            "no audio after the program started playing"
        );
    }

    /// The default output, then all of them, with the system volume. Only read: it belongs to the user.
    fn endpoints() -> Vec<(windows::Win32::Media::Audio::IMMDevice, f32, bool)> {
        use windows::Win32::Media::Audio::{eMultimedia, Endpoints::IAudioEndpointVolume};
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let all = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).unwrap();
            let mut list = vec![devices.GetDefaultAudioEndpoint(eRender, eMultimedia).unwrap()];
            list.extend((0..all.GetCount().unwrap()).map(|i| all.Item(i).unwrap()));
            list.into_iter().map(|device| {
                let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).unwrap();
                (device, volume.GetMasterVolumeLevel().unwrap(), volume.GetMute().unwrap().as_bool())
            }).collect()
        }
    }

    /// The player of the test below, in its own process. Lines on stdin set the session volume.
    #[test]
    #[ignore = "started by loopback_level_follows_the_session_volume"]
    fn tone_player() {
        let Ok(device) = std::env::var("AERRA_TONE_DEVICE") else { return };
        let _apartment = Apartment::enter();
        let device = endpoints().remove(device.parse().unwrap()).0;
        let (tx, commands) = mpsc::channel();
        thread::spawn(move || std::io::stdin().lines().map_while(std::result::Result::ok).for_each(|line| tx.send(line).unwrap()));
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
            let format = WAVEFORMATEX { wFormatTag: WAVE_FORMAT_IEEE_FLOAT, nChannels: 2, nSamplesPerSec: 48_000,
                nAvgBytesPerSec: 384_000, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
            // A session of its own: Windows remembers the volume of the default one for each program.
            let session = GUID::from_u128(std::process::id() as u128 + (1 << 100));
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY | windows::Win32::Media::Audio::AUDCLNT_STREAMFLAGS_NOPERSIST,
                2_000_000, 0, &format, Some(&session)).unwrap();
            let volume: ISimpleAudioVolume = client.GetService().unwrap();
            volume.SetMasterVolume(0.01, ptr::null()).unwrap();
            let render: IAudioRenderClient = client.GetService().unwrap();
            let size = client.GetBufferSize().unwrap();
            let (mut at, mut playing) = (0u32, false);
            loop {
                match commands.try_recv() {
                    Ok(line) if line == "mute" => volume.SetMute(true, ptr::null()).unwrap(),
                    Ok(line) => {
                        volume.SetMute(false, ptr::null()).unwrap();
                        // Never louder than 5%, whatever is asked.
                        volume.SetMasterVolume(line.parse::<f32>().unwrap().min(0.05), ptr::null()).unwrap();
                    }
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                let free = size - client.GetCurrentPadding().unwrap();
                if free > 0 {
                    let out = std::slice::from_raw_parts_mut(render.GetBuffer(free).unwrap() as *mut f32, free as usize * 2);
                    for frame in out.as_chunks_mut::<2>().0 {
                        *frame = [0.1 * (at as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin(); 2];
                        at = (at + 1) % 48_000;
                    }
                    render.ReleaseBuffer(free, 0).unwrap();
                }
                if !playing {
                    client.Start().unwrap();
                    playing = true;
                }
                thread::sleep(Duration::from_millis(30));
            }
            let _ = client.Stop();
        }
    }

    #[test]
    #[ignore = "plays a tone at 1-2% session volume (-57 dBFS at most) and captures only that player"]
    fn loopback_level_follows_the_session_volume() {
        use std::{io::Write, os::windows::process::CommandExt, process::{Command, Stdio}};
        let _apartment = Apartment::enter();
        let db = |x: f32| 20.0 * x.max(1e-9).log10();
        // The default output, and a muted one if there is any: the capture must not depend on that.
        let all = endpoints();
        let muted_output = all.iter().position(|(_, _, silenced)| *silenced).filter(|&i| i > 0);
        for index in [Some(0), muted_output].into_iter().flatten() {
            let (system, silenced) = (all[index].1, all[index].2);
            let mut player = Command::new(std::env::current_exe().unwrap())
                .args(["tone_player", "--ignored"])
                .env("AERRA_TONE_DEVICE", index.to_string())
                .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
                .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
                .spawn().unwrap();
            let mut controls = player.stdin.take().unwrap();
            let id = format!("{}:{}", player.id(), started(player.id()).unwrap());
            let input = AppInput::open(&id, Arc::default()).unwrap();
            thread::sleep(Duration::from_millis(700));
            let mut level = |command: &str| {
                writeln!(controls, "{command}").unwrap();
                record(&input, 400);
                let audio = record(&input, 600);
                (audio.iter().map(|x| x * x).sum::<f32>() / audio.len().max(1) as f32).sqrt()
            };
            let (one, two) = (level("0.01"), level("0.02"));
            let muted = level("mute");
            assert!(input.muted(), "the mute of the player was not noticed");
            let again = level("0.01");
            assert!(!input.muted());
            // Does the volume of the program that captures change what it hears?
            let own: Option<ISimpleAudioVolume> = own_volume();
            let quieter = own.map(|own| unsafe {
                let before = own.GetMasterVolume().unwrap();
                own.SetMasterVolume(0.1, ptr::null()).unwrap();
                let heard = level("0.01");
                // A new capture must not inherit it.
                own.SetMute(true, ptr::null()).unwrap();
                let fresh = AppInput::open(&id, Arc::default()).unwrap();
                record(&fresh, 300);
                let next = record(&fresh, 600).iter().fold(0.0f32, |p, x| p.max(x.abs()));
                own.SetMute(false, ptr::null()).unwrap();
                own.SetMasterVolume(before, ptr::null()).unwrap();
                eprintln!("a capture opened while the first one is muted: peak {:.1} dBFS", db(next));
                assert!((db(next) + 60.0).abs() < 1.5, "a new capture inherited the mixer volume of the app");
                heard
            });
            drop(controls);
            let _ = player.wait();
            eprintln!("output {index}: system volume {system:.1} dB, muted {silenced} | session 1% {:.1}, 2% {:.1}, muted {:.1}, 1% again {:.1}, capturing program at 10% {:?} dBFS",
                db(one), db(two), db(muted), db(again), quieter.map(db));
            // The player sends -23 dBFS RMS.
            assert!((db(two) - db(one) - 6.0).abs() < 1.0);
            assert!(muted < 1e-7);
        }
    }

    /// Volume of this process in the Windows mixer, when it has a session.
    fn own_volume() -> Option<ISimpleAudioVolume> {
        unsafe {
            for (device, ..) in endpoints() {
                let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).unwrap();
                let sessions = manager.GetSessionEnumerator().unwrap();
                for i in 0..sessions.GetCount().unwrap() {
                    let session = sessions.GetSession(i).unwrap();
                    if session.cast::<IAudioSessionControl2>().unwrap().GetProcessId().ok() == Some(std::process::id()) {
                        return session.cast().ok();
                    }
                }
            }
        }
        None
    }

    #[test]
    #[ignore = "opens the whole computer's sound on this machine, plays nothing"]
    fn system_capture_opens_and_reads_without_error() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let input = AppInput::open_system(cancelled).expect("Windows refused the system loopback");
        let until = std::time::Instant::now() + Duration::from_millis(800);
        while std::time::Instant::now() < until {
            input.read().expect("system capture failed while reading");
            thread::sleep(Duration::from_millis(50));
        }
        input.check().unwrap();
    }

    #[test]
    #[ignore = "prints the live audio sessions and the list built from them"]
    fn print_live_audio_sessions() {
        let table = processes();
        for (pid, audible) in session_owners().unwrap() {
            let chain = ancestors(pid, &table, true, &started);
            let exe = table.get(&pid).map(|p| p.exe.as_str()).unwrap_or("?");
            let root = chain.last().copied().unwrap_or(pid);
            let described = describe(root, audible, &table).map(|a| a.name);
            eprintln!("SESSION pid={pid} exe={exe} audible={audible} root={root} own={} described={described:?}",
                is_own(pid, std::process::id(), &table, &started));
        }
        for app in list().unwrap() {
            eprintln!("LISTED {} {} audible={}", app.id, app.name, app.audible);
        }
        let _apartment = Apartment::enter();
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let endpoints = devices
                .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                .unwrap();
            for index in 0..endpoints.GetCount().unwrap() {
                let endpoint = endpoints.Item(index).unwrap();
                let manager: IAudioSessionManager2 = endpoint.Activate(CLSCTX_ALL, None).unwrap();
                let sessions = manager.GetSessionEnumerator().unwrap();
                for i in 0..sessions.GetCount().unwrap() {
                    let session = sessions.GetSession(i).unwrap();
                    let control: IAudioSessionControl2 = session.cast().unwrap();
                    let pid = control.GetProcessId().unwrap_or(0);
                    eprintln!(
                        "RAW endpoint={index} pid={pid} exe={} state={:?} system={}",
                        table.get(&pid).map(|p| p.exe.as_str()).unwrap_or("?"),
                        session.GetState().map(|s| s.0),
                        control.IsSystemSoundsSession().0 == 0
                    );
                }
            }
        }
    }

    #[test]
    fn app_list_never_includes_aerra_voice() {
        let apps = list().unwrap();
        let own = std::process::id().to_string() + ":";
        assert!(apps.iter().all(|a| !a.id.starts_with(&own)));
        assert!(apps.windows(2).all(|w| w[0].audible >= w[1].audible));
    }
}
