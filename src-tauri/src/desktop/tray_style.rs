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
                -px(14),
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
                px(15)
            } else {
                px(34).max(rect.bottom + px(10))
            };
            popup.rows.push(Row {
                text,
                checked,
                original_type: item.fType,
                original_state: item.fState,
                width: if separator {
                    0
                } else {
                    (rect.right + px(52)).max(px(168)) as u32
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
                check.left += px(7);
                DrawTextW(dc, w!("✓"), 1, &mut check, flags);
            }
            area.left += px(24);
            area.right -= px(24);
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
// owner-drawn rows. Clip it on resize, keeping Windows navigation and placement.
unsafe extern "system" fn shape_menu(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && lp != 0 && !SHAPING.with(Cell::get) {
        let msg = &*(lp as *const CWPSTRUCT);
        if msg.message == WM_WINDOWPOSCHANGED && msg.lParam != 0 {
            let pos = &*(msg.lParam as *const WINDOWPOS);
            let mut class = [0u16; 32];
            if pos.flags & SWP_NOSIZE == 0
                && GetClassNameW(msg.hwnd, class.as_mut_ptr(), class.len() as i32) == 6
                && class[..6].iter().copied().eq("#32768".encode_utf16())
            {
                let dpi = OPEN.with(|s| s.try_borrow().ok()?.last().map(|p| p.dpi));
                if let Some(dpi) = dpi {
                    let inset = scale(2, dpi);
                    let diameter = scale(18, dpi);
                    if pos.cx > diameter + 2 * inset && pos.cy > 2 * inset {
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
            assert!(popup.rows[0].height >= 34);
            popup.restore();
            assert_eq!(GetMenuItemID(menu, 0), 42);
            assert_eq!(GetMenuStringW(menu, 0, null_mut(), 0, MF_BYPOSITION), 11);
        }
        DestroyMenu(menu);
    }
}
