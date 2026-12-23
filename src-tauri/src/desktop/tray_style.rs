//! Give the Windows tray popup its own spacing without replacing native menu navigation.
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::Threading::GetCurrentThreadId,
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            Controls::{
                DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_GRAYED, ODS_SELECTED, ODT_MENU,
            },
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

// Logical pixels at 96 DPI. Measurement and painting must reserve the same gutters.
const FONT_HEIGHT: i32 = 12;
const ROW_HEIGHT: i32 = 28;
const TEXT_INSET: i32 = 20;
/// Cut off all around by the rounded shape.
const FRAME: i32 = 2;
/// Free space between the visible menu and the side of the screen, as other flyouts of Windows leave.
const EDGE_GAP: i32 = 12;

static DARK: AtomicBool = AtomicBool::new(false);
thread_local! {
    static SHAPING: Cell<bool> = const { Cell::new(false) };
    static OPEN:RefCell<Vec<Popup>>=const{RefCell::new(Vec::new())};
}

pub(super) fn install(main: &tauri::WebviewWindow) {
    DARK.store(
        matches!(main.theme(), Ok(tauri::Theme::Dark)),
        Ordering::Relaxed,
    );
    main.on_window_event(|event| {
        if let tauri::WindowEvent::ThemeChanged(theme) = event {
            DARK.store(*theme == tauri::Theme::Dark, Ordering::Relaxed);
        }
    });
    // Limit the subclass to the tray-icon window on this GUI thread. If the
    // platform changes its class, the original system menu remains intact.
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), Some(attach), 0);
    }
}

unsafe extern "system" fn attach(hwnd: HWND, _: LPARAM) -> i32 {
    let mut name = [0u16; 64];
    let len = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32);
    if name[..len as usize]
        .iter()
        .copied()
        .eq("tray_icon_app".encode_utf16())
    {
        SetWindowSubclass(hwnd, Some(handle), 1, 0);
    }
    1
}

struct Row {
    text: Vec<u16>,
    original_type: u32,
    original_state: u32,
    checked: bool,
    width: u32,
    height: u32,
}

struct Popup {
    hook: HHOOK,
    menu: HMENU,
    old: MENUINFO,
    brush: HBRUSH,
    font: HFONT,
    dark: bool,
    dpi: i32,
    rows: Vec<Row>,
    first: usize,
}

fn scale(px: i32, dpi: i32) -> i32 {
    (px * dpi + 48) / 96
}

/// Where a menu of this width starts so that `gap` stays free on both sides. A menu too wide for that
/// keeps the place Windows gave it.
fn off_the_edge(x: i32, width: i32, left: i32, right: i32, gap: i32) -> i32 {
    if width + 2 * gap > right - left { x } else { x.clamp(left + gap, right - gap - width) }
}

/// Windows puts a menu that does not fit right against the side of the screen. Called while it is placed,
/// before it is painted. Submenus follow, they are placed from the window above them.
unsafe fn leave_gap(hwnd: HWND, pos: &WINDOWPOS, dpi: i32) {
    let mut at = RECT::default();
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if pos.flags & SWP_NOMOVE != 0 && pos.flags & SWP_NOSIZE != 0
        || GetWindowRect(hwnd, &mut at) == 0
        || at.right - at.left <= scale(4 * FRAME, dpi)
        || GetMonitorInfoW(MonitorFromRect(&at, MONITOR_DEFAULTTONEAREST), &mut monitor) == 0 {
        return;
    }
    let work = monitor.rcWork;
    let x = off_the_edge(at.left, at.right - at.left, work.left, work.right, scale(EDGE_GAP - FRAME, dpi));
    if x != at.left {
        SetWindowPos(hwnd, null_mut(), x, at.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

impl Popup {
    unsafe fn open(hwnd: HWND, menu: HMENU, first: usize) -> Option<Self> {
        let count = GetMenuItemCount(menu);
        if count <= 0 {
            return None;
        }
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            (&mut hc as *mut HIGHCONTRASTW).cast(),
            0,
        ) != 0
            && hc.dwFlags & HCF_HIGHCONTRASTON != 0
        {
            return None;
        }
        let mut old = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND | MIM_STYLE,
            ..Default::default()
        };
        if GetMenuInfo(menu, &mut old) == 0 {
            return None;
        }
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        let (mut x, mut y) = (96, 96);
        GetDpiForMonitor(
            MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST),
            MDT_EFFECTIVE_DPI,
            &mut x,
            &mut y,
        );
        let dpi = x.clamp(96, 480) as i32;
        let px = |n| scale(n, dpi);
        let dark = DARK.load(Ordering::Relaxed);
        let mut popup = Self {
            hook: null_mut(),
            menu,
            old,
            first,
            dpi,
            dark,
            rows: Vec::new(),
            brush: CreateSolidBrush(if dark { 0x202020 } else { 0xfafafa }),
            font: CreateFontW(
                -px(FONT_HEIGHT),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET as _,
                0,
                0,
                CLEARTYPE_QUALITY as _,
                0,
                w!("Segoe UI"),
            ),
        };
        if popup.font.is_null() || popup.brush.is_null() {
            return None;
        }
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return None;
        }
        let saved = SelectObject(dc, popup.font);
        for pos in 0..count as u32 {
            let mut item = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_DATA | MIIM_STATE,
                ..Default::default()
            };
            if GetMenuItemInfoW(menu, pos, 1, &mut item) == 0
                || item.dwItemData != 0
                || item.fType & MFT_OWNERDRAW != 0
            {
                break;
            }
            let separator = item.fType & MFT_SEPARATOR != 0;
            let len = GetMenuStringW(menu, pos, null_mut(), 0, MF_BYPOSITION);
            let mut buf = vec![0u16; len.max(0) as usize + 1];
            let n = GetMenuStringW(menu, pos, buf.as_mut_ptr(), buf.len() as i32, MF_BYPOSITION);
            if !separator && n <= 0 {
                break;
            }
            let name = String::from_utf16_lossy(&buf[..n as usize]).replace("&&", "&");
            let checked = name.starts_with("✓  ");
            let text: Vec<u16> = name
                .strip_prefix("✓  ")
                .unwrap_or(&name)
                .encode_utf16()
                .collect();
            let mut rect = RECT::default();
            if !text.is_empty() {
                DrawTextW(
                    dc,
                    text.as_ptr(),
                    text.len() as i32,
                    &mut rect,
                    DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            let height = if separator {
                px(17)
            } else {
                px(ROW_HEIGHT).max(rect.bottom + px(8))
            };
            popup.rows.push(Row {
                text,
                checked,
                original_type: item.fType,
                original_state: item.fState,
                width: if separator {
                    0
                } else {
                    (rect.right + 2 * px(TEXT_INSET) + px(4)).max(px(168)) as u32
                },
                height: height as u32,
            });
        }
        SelectObject(dc, saved);
        ReleaseDC(hwnd, dc);
        if popup.rows.len() != count as usize {
            return None;
        }
        let style = MENUINFO {
            dwStyle: old.dwStyle | MNS_NOCHECK,
            hbrBack: popup.brush,
            ..old
        };
        if SetMenuInfo(menu, &style) == 0 {
            return None;
        }
        for (i, row) in popup.rows.iter().enumerate() {
            let sep = row.original_type & MFT_SEPARATOR != 0;
            let item = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_DATA | MIIM_STATE,
                fType: (row.original_type & !MFT_SEPARATOR) | MFT_OWNERDRAW,
                fState: row.original_state | if sep { MFS_DISABLED } else { 0 },
                dwItemData: first + i,
                ..Default::default()
            };
            if SetMenuItemInfoW(menu, i as u32, 1, &item) == 0 {
                popup.restore();
                return None;
            }
        }
        // The root owns the thread-local hook for the entire submenu chain.
        if first == 1 && !hwnd.is_null() {
            popup.hook = SetWindowsHookExW(
                WH_CALLWNDPROC,
                Some(shape_menu),
                null_mut(),
                GetCurrentThreadId(),
            );
        }
        Some(popup)
    }

    unsafe fn restore(&self) {
        if IsMenu(self.menu) == 0 {
            return;
        }
        for (i, row) in self.rows.iter().enumerate() {
            let item = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_DATA | MIIM_STATE,
                fType: row.original_type,
                fState: row.original_state,
                ..Default::default()
            };
            SetMenuItemInfoW(self.menu, i as u32, 1, &item);
        }
        SetMenuInfo(self.menu, &self.old);
    }

    unsafe fn draw(&self, row: &Row, item: &DRAWITEMSTRUCT) {
        let dc = item.hDC;
        let mut area = item.rcItem;
        let px = |n| scale(n, self.dpi);
        let disabled = item.itemState & (ODS_DISABLED | ODS_GRAYED) != 0;
        let selected = item.itemState & ODS_SELECTED != 0 && !disabled;
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        FillRect(dc, &area, self.brush);
        if row.original_type & MFT_SEPARATOR != 0 {
            area.top = (area.top + area.bottom) / 2;
            area.bottom = area.top + px(1);
            let line = GetStockObject(DC_BRUSH) as HBRUSH;
            SetDCBrushColor(dc, if self.dark { 0x494949 } else { 0xdedede });
            FillRect(dc, &area, line);
        } else {
            if selected {
                SelectObject(dc, GetStockObject(NULL_PEN));
                SelectObject(dc, GetStockObject(DC_BRUSH));
                SetDCBrushColor(dc, if self.dark { 0x383838 } else { 0xeeeeee });
                RoundRect(
                    dc,
                    area.left + px(4),
                    area.top + px(1),
                    area.right - px(4),
                    area.bottom - px(1),
                    px(9),
                    px(9),
                );
            }
            SelectObject(dc, self.font);
            SetBkMode(dc, TRANSPARENT as _);
            SetTextColor(
                dc,
                match (self.dark, disabled) {
                    (true, false) => 0xf4f4f4,
                    (true, true) => 0xb0aaa6,
                    (false, false) => 0x202020,
                    (false, true) => 0x626262,
                },
            );
            let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
            if row.checked {
                let mut check = area;
                check.left += px(5);
                DrawTextW(dc, w!("✓"), 1, &mut check, flags);
            }
            area.left += px(TEXT_INSET);
            area.right -= px(TEXT_INSET);
            DrawTextW(
                dc,
                row.text.as_ptr(),
                row.text.len() as i32,
                &mut area,
                flags,
            );
        }
        RestoreDC(dc, saved);
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            if !self.hook.is_null() {
                UnhookWindowsHookEx(self.hook);
            }
            DeleteObject(self.font);
            DeleteObject(self.brush);
        }
    }
}

// Native popup windows paint a separate light non-client frame outside the
// owner-drawn rows. Clip it on resize and keep it off the side of the screen. Navigation stays native.
unsafe extern "system" fn shape_menu(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && lp != 0 && !SHAPING.with(Cell::get) {
        let msg = &*(lp as *const CWPSTRUCT);
        if msg.message == WM_WINDOWPOSCHANGED && msg.lParam != 0 {
            let pos = &*(msg.lParam as *const WINDOWPOS);
            let mut class = [0u16; 32];
            if GetClassNameW(msg.hwnd, class.as_mut_ptr(), class.len() as i32) == 6
                && class[..6].iter().copied().eq("#32768".encode_utf16())
            {
                let dpi = OPEN.with(|s| s.try_borrow().ok()?.last().map(|p| p.dpi));
                if let Some(dpi) = dpi {
                    // SetWindowPos sends the same message again.
                    SHAPING.with(|busy| busy.set(true));
                    leave_gap(msg.hwnd, pos, dpi);
                    SHAPING.with(|busy| busy.set(false));
                    let inset = scale(FRAME, dpi);
                    let diameter = scale(18, dpi);
                    if pos.flags & SWP_NOSIZE == 0 && pos.cx > diameter + 2 * inset && pos.cy > 2 * inset {
                        let region = CreateRoundRectRgn(
                            inset,
                            inset,
                            pos.cx - inset + 1,
                            pos.cy - inset + 1,
                            diameter,
                            diameter,
                        );
                        // Windows owns the region only after a successful call.
                        // SetWindowRgn sends synchronous window position messages.
                        SHAPING.with(|busy| busy.set(true));
                        if !region.is_null() && SetWindowRgn(msg.hwnd, region, 0) == 0 {
                            DeleteObject(region);
                        }
                        SHAPING.with(|busy| busy.set(false));
                    }
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

unsafe extern "system" fn handle(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_INITMENUPOPUP => {
            let result = DefSubclassProc(hwnd, msg, wp, lp);
            let menu = wp as HMENU;
            let first =
                OPEN.with(|stack| stack.borrow().last().map_or(1, |p| p.first + p.rows.len()));
            if let Some(popup) = Popup::open(hwnd, menu, first) {
                OPEN.with(|stack| stack.borrow_mut().push(popup));
            }
            return result;
        }
        WM_UNINITMENUPOPUP | WM_EXITMENULOOP | WM_NCDESTROY => {
            if msg == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, Some(handle), 1);
            }
            let closed = OPEN.with(|stack| {
                let mut stack = stack.borrow_mut();
                let index = if msg != WM_UNINITMENUPOPUP {
                    0
                } else {
                    stack
                        .iter()
                        .position(|p| p.menu == wp as HMENU)
                        .unwrap_or(stack.len())
                };
                stack.split_off(index)
            });
            for popup in closed.into_iter().rev() {
                popup.restore()
            }
        }
        WM_MEASUREITEM | WM_DRAWITEM if wp == 0 && lp != 0 => {
            let handled = OPEN.with(|stack| {
                let stack = stack.borrow();
                if msg == WM_MEASUREITEM {
                    let item = &mut *(lp as *mut MEASUREITEMSTRUCT);
                    if item.CtlType != ODT_MENU {
                        return false;
                    }
                    for popup in stack.iter().rev() {
                        if let Some(row) = popup.rows.get(item.itemData.wrapping_sub(popup.first)) {
                            item.itemWidth = row.width;
                            item.itemHeight = row.height;
                            return true;
                        }
                    }
                } else {
                    let item = &*(lp as *const DRAWITEMSTRUCT);
                    if item.CtlType != ODT_MENU {
                        return false;
                    }
                    for popup in stack.iter().rev() {
                        if popup.menu == item.hwndItem as HMENU {
                            if let Some(row) =
                                popup.rows.get(item.itemData.wrapping_sub(popup.first))
                            {
                                popup.draw(row, item);
                                return true;
                            }
                        }
                    }
                }
                false
            });
            if handled {
                return 1;
            }
        }
        _ => (),
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

#[test]
fn compact_menu_scales_with_monitor_dpi() {
    assert_eq!(scale(ROW_HEIGHT, 115), 34);
    assert_eq!(scale(FONT_HEIGHT, 115), 14);
    assert_eq!(scale(TEXT_INSET, 115), 24);
    assert_eq!(scale(ROW_HEIGHT, 192), 56);
}

#[test]
fn popup_restores_items_for_repeated_opening() {
    unsafe {
        let menu = CreatePopupMenu();
        assert!(!menu.is_null());
        assert_ne!(AppendMenuW(menu, MF_STRING, 42, w!("✓  Settings")), 0);
        assert_ne!(AppendMenuW(menu, MF_SEPARATOR, 0, null_mut()), 0);
        for _ in 0..2 {
            let popup = Popup::open(null_mut(), menu, 1).expect("style popup");
            assert_eq!(popup.rows.len(), 2);
            assert!(popup.rows[0].checked);
            assert_eq!(String::from_utf16_lossy(&popup.rows[0].text), "Settings");
            assert!(popup.rows[0].height >= scale(ROW_HEIGHT, popup.dpi) as u32);
            assert!(popup.rows[1].height < popup.rows[0].height);
            popup.restore();
            assert_eq!(GetMenuItemID(menu, 0), 42);
            assert_eq!(GetMenuStringW(menu, 0, null_mut(), 0, MF_BYPOSITION), 11);
        }
        DestroyMenu(menu);
    }
}

#[test]
fn a_menu_keeps_a_gap_to_the_side_of_the_screen() {
    assert_eq!(off_the_edge(1600, 340, 0, 1920, 10), 1570);
    assert_eq!(off_the_edge(1580, 340, 0, 1920, 10), 1570);
    assert_eq!(off_the_edge(900, 340, 0, 1920, 10), 900);
    assert_eq!(off_the_edge(-1920, 340, -1920, 0, 10), -1910);
    assert_eq!(off_the_edge(0, 340, 0, 350, 10), 0);
}

/// Opens the real menu with a submenu in the lower right corner, on a desktop nobody sees.
#[test]
fn windows_places_the_real_menu_with_the_gap() {
    use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, CreateDesktopW, SetThreadDesktop};
    thread_local! { static SEEN: RefCell<Vec<RECT>> = const { RefCell::new(Vec::new()) }; }
    unsafe extern "system" fn see(hwnd: HWND, _: LPARAM) -> i32 {
        let mut class = [0u16; 32];
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), 32) as usize;
        if IsWindowVisible(hwnd) != 0 && class[..len].iter().copied().eq("#32768".encode_utf16()) {
            let mut at = RECT::default();
            GetWindowRect(hwnd, &mut at);
            SEEN.with(|s| s.borrow_mut().push(at));
        }
        1
    }
    unsafe extern "system" fn tick(hwnd: HWND, _: u32, id: usize, _: u32) {
        KillTimer(hwnd, id);
        if id == 1 {
            // Down to the submenu, and into it.
            for key in [0x26, 0x27] { PostMessageW(hwnd, WM_KEYDOWN, key, 0); }
            SetTimer(hwnd, 2, 600, Some(tick));
        } else {
            EnumThreadWindows(GetCurrentThreadId(), Some(see), 0);
            EndMenu();
        }
    }
    std::thread::spawn(|| unsafe {
        let desktop = CreateDesktopW(w!("aerra-tray-test"), null_mut(), null_mut(), 0, 0x1000_0000, null_mut());
        assert!(!desktop.is_null());
        assert_ne!(SetThreadDesktop(desktop), 0);
        let hwnd = CreateWindowExW(0, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), null_mut(), null_mut());
        assert!(!hwnd.is_null());
        assert_ne!(SetWindowSubclass(hwnd, Some(handle), 1, 0), 0);
        let (menu, sub) = (CreatePopupMenu(), CreatePopupMenu());
        for i in 1..6 { AppendMenuW(sub, MF_STRING, 100 + i, w!("Microphone of the headset")); }
        for i in 1..6 { AppendMenuW(menu, MF_STRING, i, w!("A row of the tray menu")); }
        AppendMenuW(menu, MF_POPUP, sub as usize, w!("Microphone"));
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY), &mut monitor);
        let work = monitor.rcWork;
        SetTimer(hwnd, 1, 300, Some(tick));
        TrackPopupMenu(menu, TPM_BOTTOMALIGN, work.right - 60, work.bottom - 40, 0, hwnd, null_mut());
        let seen = SEEN.with(|s| s.borrow().clone());
        let (mut dpi, mut y) = (96, 96);
        GetDpiForMonitor(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY), MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
        println!("screen {} dpi {dpi} menus {:?}", work.right, seen.iter().map(|r| (r.left, r.top, r.right, r.bottom)).collect::<Vec<_>>());
        assert_eq!(seen.len(), 2, "the menu and its submenu");
        let most = work.right - scale(EDGE_GAP - FRAME, dpi as i32);
        assert_eq!(seen.iter().map(|r| r.right).max(), Some(most));
        assert!(seen.iter().all(|r| r.left > work.left));
        DestroyMenu(menu);
        DestroyWindow(hwnd);
        CloseDesktop(desktop);
    }).join().unwrap();
}
