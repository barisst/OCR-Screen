//! Ekran OCR — arka planda çalışan, kısayol tuşuyla ekran alanı seçip
//! içindeki metni Windows'un yerleşik OCR motoruyla okuyan küçük araç.
//!
//! Ctrl+Shift+O  -> alan seç (sürükle), Esc / sağ tık -> iptal
//! Sonuç: her satır, ekrandaki orijinal metnin tam üstüne, aynı konum ve
//! boyutta siyah kutu içinde seçilebilir metin olarak çizilir.
//! Sürükle = seç, çift tık = kelime, Ctrl+A / Ctrl+C, sağ tık = menü, Esc = kapat.

#![windows_subsystem = "windows"]

mod button;
mod overlay;
mod settings;

use button::BtnMode;

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use windows::core::{w, Error, Result, PCWSTR};
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const HOTKEY_ID: i32 = 1;
static HK_MODS: AtomicU32 = AtomicU32::new(0);
static HK_VK: AtomicU32 = AtomicU32::new(0);
static TRAY_ICON: AtomicIsize = AtomicIsize::new(0);

const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_OCR: u32 = WM_APP + 2;
const WM_APP_GLOW: u32 = WM_APP + 3;
const COPIED_TIMER: usize = 7;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_SCANALL: u32 = WM_APP + 5;
const WM_APP_COPYALL: u32 = WM_APP + 6;
const WM_APP_COPYSEL: u32 = WM_APP + 7;
const ID_SELECT: usize = 100;
const ID_EXIT: usize = 101;
const ID_AUTOSTART: usize = 102;
const ID_HOTKEY_CUSTOM: usize = 103;
const ID_PRESET_BASE: usize = 110;
const CF_UNICODETEXT: u32 = 13;

static HINST: AtomicIsize = AtomicIsize::new(0);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static SEL_HWND: AtomicIsize = AtomicIsize::new(0);
static RESULT_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn to_hwnd(v: isize) -> HWND {
    HWND(v as *mut c_void)
}
fn hinst() -> HINSTANCE {
    HINSTANCE(HINST.load(Ordering::Relaxed) as *mut c_void)
}
fn loword(v: usize) -> u32 {
    (v & 0xffff) as u32
}
fn mouse_pt(lp: LPARAM) -> POINT {
    POINT {
        x: (lp.0 & 0xffff) as i16 as i32,
        y: ((lp.0 >> 16) & 0xffff) as i16 as i32,
    }
}

// ───────────────────────────── main ─────────────────────────────

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Tek örnek
        let _mutex = CreateMutexW(None, false, w!("Local\\EkranOcr_SingleInstance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }

        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        HINST.store(instance.0 as isize, Ordering::Relaxed);

        let main_class = WNDCLASSW {
            lpfnWndProc: Some(main_proc),
            hInstance: instance,
            lpszClassName: w!("EkranOcrMain"),
            ..Default::default()
        };
        let sel_class = WNDCLASSW {
            lpfnWndProc: Some(sel_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_CROSS)?,
            lpszClassName: w!("EkranOcrSelect"),
            ..Default::default()
        };
        let res_class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(result_proc),
            hInstance: instance,
            lpszClassName: w!("EkranOcrResult"),
            ..Default::default()
        };
        RegisterClassW(&main_class);
        RegisterClassW(&sel_class);
        RegisterClassW(&res_class);
        let layer_class = WNDCLASSW {
            lpfnWndProc: Some(overlay::layer_proc),
            hInstance: instance,
            lpszClassName: overlay::LAYER_CLASS,
            ..Default::default()
        };
        RegisterClassW(&layer_class);
        let button_class = WNDCLASSW {
            lpfnWndProc: Some(button::button_proc),
            hInstance: instance,
            lpszClassName: button::BUTTON_CLASS,
            ..Default::default()
        };
        RegisterClassW(&button_class);
        let capture_class = WNDCLASSW {
            lpfnWndProc: Some(settings::capture_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: settings::CAPTURE_CLASS,
            ..Default::default()
        };
        RegisterClassW(&capture_class);

        let main = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EkranOcrMain"),
            w!("Ekran OCR"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )?;
        MAIN_HWND.store(main.0 as isize, Ordering::Relaxed);
        button::NOTIFY_HWND.store(main.0 as isize, Ordering::Relaxed);
        settings::NOTIFY_HWND.store(main.0 as isize, Ordering::Relaxed);
        TRAY_ICON.store(settings::make_tray_icon().0 as isize, Ordering::Relaxed);
        settings::init_autostart();
        let (m, v) = settings::load_hotkey();
        HK_MODS.store(m, Ordering::Relaxed);
        HK_VK.store(v, Ordering::Relaxed);
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);

        add_tray(main);

        if !register_hotkey(main, m, v) {
            warn_hotkey_busy(main, m, v);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

// ───────────────────────────── tray ─────────────────────────────

unsafe fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: HICON(TRAY_ICON.load(Ordering::Relaxed) as *mut c_void),
        ..Default::default()
    };
    let tip = format!("Ekran OCR — tıkla veya {}", hotkey_label());
    let tip: Vec<u16> = tip.encode_utf16().take(nid.szTip.len() - 1).collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

fn hotkey_label() -> String {
    settings::hotkey_name(HK_MODS.load(Ordering::Relaxed), HK_VK.load(Ordering::Relaxed))
}

unsafe fn update_tray(hwnd: HWND) {
    let nid = tray_data(hwnd);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn register_hotkey(hwnd: HWND, mods: u32, vk: u32) -> bool {
    RegisterHotKey(hwnd, HOTKEY_ID, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk).is_ok()
}

unsafe fn warn_hotkey_busy(hwnd: HWND, mods: u32, vk: u32) {
    let text = format!(
        "{} kısayolu başka bir program tarafından kullanılıyor.\nTepsi simgesine sağ tıklayıp başka bir kısayol seçebilirsiniz.",
        settings::hotkey_name(mods, vk)
    );
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    MessageBoxW(hwnd, PCWSTR(wide.as_ptr()), w!("Ekran OCR"), MB_ICONWARNING);
}

/// Yeni kısayolu dener; olmazsa eskisine döner.
unsafe fn apply_hotkey(hwnd: HWND, mods: u32, vk: u32) {
    let (om, ov) = (HK_MODS.load(Ordering::Relaxed), HK_VK.load(Ordering::Relaxed));
    let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
    if register_hotkey(hwnd, mods, vk) {
        HK_MODS.store(mods, Ordering::Relaxed);
        HK_VK.store(vk, Ordering::Relaxed);
        settings::save_hotkey(mods, vk);
        update_tray(hwnd);
    } else {
        let _ = register_hotkey(hwnd, om, ov);
        warn_hotkey_busy(hwnd, mods, vk);
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn add_tray(hwnd: HWND) {
    let nid = tray_data(hwnd);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn remove_tray(hwnd: HWND) {
    let nid = tray_data(hwnd);
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let Ok(sub) = CreatePopupMenu() else { return };
    let (cm, cv) = (HK_MODS.load(Ordering::Relaxed), HK_VK.load(Ordering::Relaxed));
    let label = hotkey_label();

    let select = wide_z(&format!("Alan seç\t{label}"));
    let _ = AppendMenuW(menu, MF_STRING | MF_DEFAULT, ID_SELECT, PCWSTR(select.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let auto = if settings::autostart_enabled() { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(menu, MF_STRING | auto, ID_AUTOSTART, w!("Windows başlangıcında çalıştır"));

    // Kısayol alt menüsü: hazırlar + özel
    let mut names: Vec<Vec<u16>> = Vec::new();
    let mut custom = true;
    for (i, &(m, v)) in settings::PRESETS.iter().enumerate() {
        let cur = m == cm && v == cv;
        custom &= !cur;
        names.push(wide_z(&settings::hotkey_name(m, v)));
        let flag = if cur { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(sub, MF_STRING | flag, ID_PRESET_BASE + i, PCWSTR(names.last().unwrap().as_ptr()));
    }
    let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
    let custom_text = if custom {
        wide_z(&format!("Özel: {label}  (değiştir…)"))
    } else {
        wide_z("Yeni kısayol belirle…")
    };
    let flag = if custom { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(sub, MF_STRING | flag, ID_HOTKEY_CUSTOM, PCWSTR(custom_text.as_ptr()));
    let hk_text = wide_z(&format!("Kısayol: {label}"));
    let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(hk_text.as_ptr()));

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("Çıkış"));
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None);
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            start_selection();
            LRESULT(0)
        }
        WM_APP_TRAY => {
            match loword(lp.0 as usize) {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(hwnd),
                WM_LBUTTONUP => start_selection(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match loword(wp.0) as usize {
                ID_SELECT => start_selection(),
                ID_EXIT => {
                    let _ = DestroyWindow(hwnd);
                }
                ID_AUTOSTART => settings::set_autostart(!settings::autostart_enabled()),
                ID_HOTKEY_CUSTOM => {
                    // Yakalama sırasında mevcut kısayol tetiklenmesin
                    let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
                    settings::open_capture(hinst());
                }
                id if (ID_PRESET_BASE..ID_PRESET_BASE + settings::PRESETS.len()).contains(&id) => {
                    let (m, v) = settings::PRESETS[id - ID_PRESET_BASE];
                    apply_hotkey(hwnd, m, v);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_OCR => {
            let done = Box::from_raw(lp.0 as *mut OcrDone);
            let sel = SEL_HWND.load(Ordering::Relaxed);
            if sel != 0 {
                let sp = GetWindowLongPtrW(to_hwnd(sel), GWLP_USERDATA) as *const Selection;
                if !sp.is_null() {
                    let s = &*sp;
                    show_result(&done, s.shot_dc, done.region.left - s.vx, done.region.top - s.vy);
                }
                let _ = DestroyWindow(to_hwnd(sel));
            }
            drop(done);
            // Boşta kalan belleği sisteme geri ver
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            LRESULT(0)
        }
        settings::WM_APP_SETHOTKEY => {
            if lp.0 == 0 {
                // iptal: eski kısayolu geri yükle
                let (m, v) = (HK_MODS.load(Ordering::Relaxed), HK_VK.load(Ordering::Relaxed));
                let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
                let _ = register_hotkey(hwnd, m, v);
            } else {
                apply_hotkey(hwnd, wp.0 as u32, lp.0 as u32);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_DPICHANGED | WM_DISPLAYCHANGE => {
            // Tema (açık/koyu görev çubuğu) veya ölçek değişmiş olabilir: tepsi ikonunu yeniden çiz
            let old = TRAY_ICON.swap(settings::make_tray_icon().0 as isize, Ordering::Relaxed);
            update_tray(hwnd);
            if old != 0 {
                let _ = DestroyIcon(HICON(old as *mut c_void));
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_APP_GLOW => {
            glow_refresh();
            LRESULT(0)
        }
        button::WM_APP_BUTTON => {
            let sel = SEL_HWND.load(Ordering::Relaxed);
            let res = RESULT_HWND.load(Ordering::Relaxed);
            if wp.0 == button::PART_CLOSE {
                // ✕ = Esc
                if sel != 0 {
                    let _ = PostMessageW(to_hwnd(sel), WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
                } else if res != 0 {
                    close_result();
                }
            } else if sel != 0 {
                let _ = PostMessageW(to_hwnd(sel), WM_APP_SCANALL, WPARAM(0), LPARAM(0));
            } else if res != 0 && wp.0 == button::PART_SELECTED {
                // Seçileni kopyala → kopyala ve arayüzü kapat
                SendMessageW(to_hwnd(res), WM_APP_COPYSEL, WPARAM(0), LPARAM(0));
                close_result();
            } else if res != 0 {
                // Tümünü kopyala → kopyala ve arayüzü kapat
                SendMessageW(to_hwnd(res), WM_APP_COPYALL, WPARAM(0), LPARAM(0));
                close_result();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            overlay::glow_hide();
            button::button_hide();
            remove_tray(hwnd);
            let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => {
            if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Relaxed) {
                add_tray(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

/// OCR modu (seçim ekranı veya sonuç penceresi) açıkken ekran kenarı parlar.
unsafe fn glow_refresh() {
    if SEL_HWND.load(Ordering::Relaxed) != 0 || RESULT_HWND.load(Ordering::Relaxed) != 0 {
        overlay::glow_show(hinst());
        button::button_raise();
    } else {
        overlay::glow_hide();
        button::button_hide();
    }
}

unsafe fn post_glow_refresh() {
    let main = to_hwnd(MAIN_HWND.load(Ordering::Relaxed));
    let _ = PostMessageW(main, WM_APP_GLOW, WPARAM(0), LPARAM(0));
}

// ─────────────────────────── selection ──────────────────────────

struct Selection {
    vx: i32,
    vy: i32,
    shot_dc: HDC,
    shot_bmp: HBITMAP,
    shot_old: HGDIOBJ,
    dim_dc: HDC,
    dim_bmp: HBITMAP,
    dim_old: HGDIOBJ,
    frame_brush: HBRUSH,
    start: POINT,
    cur: POINT,
    dragging: bool,
    busy: bool,
}

impl Selection {
    fn rect(&self) -> RECT {
        RECT {
            left: self.start.x.min(self.cur.x),
            top: self.start.y.min(self.cur.y),
            right: self.start.x.max(self.cur.x),
            bottom: self.start.y.max(self.cur.y),
        }
    }
    fn active(&self) -> bool {
        self.dragging || self.busy
    }
}

impl Drop for Selection {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.shot_dc, self.shot_old);
            let _ = DeleteObject(self.shot_bmp);
            let _ = DeleteDC(self.shot_dc);
            SelectObject(self.dim_dc, self.dim_old);
            let _ = DeleteObject(self.dim_bmp);
            let _ = DeleteDC(self.dim_dc);
            let _ = DeleteObject(self.frame_brush);
        }
    }
}

unsafe fn start_selection() {
    if SEL_HWND.load(Ordering::Relaxed) != 0 {
        return;
    }
    close_result();

    let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);

    // Ekran görüntüsü
    let screen = GetDC(None);
    let shot_dc = CreateCompatibleDC(screen);
    let shot_bmp = CreateCompatibleBitmap(screen, vw, vh);
    let shot_old = SelectObject(shot_dc, shot_bmp);
    let _ = BitBlt(shot_dc, 0, 0, vw, vh, screen, vx, vy, SRCCOPY | CAPTUREBLT);

    // Karartılmış kopya (seçim dışında kalan alan)
    let dim_dc = CreateCompatibleDC(screen);
    let dim_bmp = CreateCompatibleBitmap(screen, vw, vh);
    let dim_old = SelectObject(dim_dc, dim_bmp);
    let _ = BitBlt(dim_dc, 0, 0, vw, vh, shot_dc, 0, 0, SRCCOPY);
    let black_dc = CreateCompatibleDC(screen);
    let black_bmp = CreateCompatibleBitmap(screen, 1, 1);
    let black_old = SelectObject(black_dc, black_bmp);
    let _ = PatBlt(black_dc, 0, 0, 1, 1, BLACKNESS);
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 120,
        AlphaFormat: 0,
    };
    let _ = GdiAlphaBlend(dim_dc, 0, 0, vw, vh, black_dc, 0, 0, 1, 1, blend);
    SelectObject(black_dc, black_old);
    let _ = DeleteObject(black_bmp);
    let _ = DeleteDC(black_dc);
    ReleaseDC(None, screen);

    let sel = Box::new(Selection {
        vx,
        vy,
        shot_dc,
        shot_bmp,
        shot_old,
        dim_dc,
        dim_bmp,
        dim_old,
        frame_brush: CreateSolidBrush(COLORREF(0x00FFB040)), // açık mavi (BGR)
        start: POINT::default(),
        cur: POINT::default(),
        dragging: false,
        busy: false,
    });
    let raw = Box::into_raw(sel);

    match CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        w!("EkranOcrSelect"),
        w!("Ekran OCR"),
        WS_POPUP,
        vx,
        vy,
        vw,
        vh,
        None,
        None,
        hinst(),
        Some(raw as *const c_void),
    ) {
        Ok(hwnd) => {
            SEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
            overlay::glow_show(hinst());
            let mut cur = POINT::default();
            let _ = GetCursorPos(&mut cur);
            let mon = MonitorFromPoint(cur, MONITOR_DEFAULTTONEAREST);
            button::button_show(hinst(), Some(mon), BtnMode::Scan, Vec::new());
        }
        Err(_) => drop(Box::from_raw(raw)),
    }
}

unsafe fn invalidate(hwnd: HWND, a: RECT, b: RECT) {
    let mut u = RECT {
        left: a.left.min(b.left) - 3,
        top: a.top.min(b.top) - 3,
        right: a.right.max(b.right) + 3,
        bottom: a.bottom.max(b.bottom) + 3,
    };
    if u.right <= u.left {
        u = b;
    }
    let _ = InvalidateRect(hwnd, Some(&u), false);
}

unsafe extern "system" fn sel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lp.0 as *const CREATESTRUCTW;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Selection;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let s = &*p;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let pr = ps.rcPaint;
            let r = s.rect();
            let has = s.active() && r.right > r.left && r.bottom > r.top;
            if has {
                ExcludeClipRect(hdc, r.left, r.top, r.right, r.bottom);
            }
            let _ = BitBlt(
                hdc,
                pr.left,
                pr.top,
                pr.right - pr.left,
                pr.bottom - pr.top,
                s.dim_dc,
                pr.left,
                pr.top,
                SRCCOPY,
            );
            if has {
                SelectClipRgn(hdc, None);
                let _ = BitBlt(
                    hdc,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    s.shot_dc,
                    r.left,
                    r.top,
                    SRCCOPY,
                );
                let outer = RECT {
                    left: r.left - 1,
                    top: r.top - 1,
                    right: r.right + 1,
                    bottom: r.bottom + 1,
                };
                FrameRect(hdc, &outer, s.frame_brush);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cur = if (*p).busy { IDC_WAIT } else { IDC_CROSS };
            if let Ok(c) = LoadCursorW(None, cur) {
                SetCursor(c);
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let s = &mut *p;
            if !s.busy {
                let pt = mouse_pt(lp);
                s.start = pt;
                s.cur = pt;
                s.dragging = true;
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let s = &mut *p;
            if s.dragging {
                let old = s.rect();
                s.cur = mouse_pt(lp);
                let new = s.rect();
                invalidate(hwnd, old, new);
                let (vx, vy) = (s.vx, s.vy);
                button::button_avoid(vec![RECT {
                    left: new.left + vx,
                    top: new.top + vy,
                    right: new.right + vx,
                    bottom: new.bottom + vy,
                }]);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (r, vx, vy, shot_dc) = {
                let s = &mut *p;
                if !s.dragging {
                    return LRESULT(0);
                }
                s.dragging = false;
                s.cur = mouse_pt(lp);
                (s.rect(), s.vx, s.vy, s.shot_dc)
            };
            let _ = ReleaseCapture();
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w < 4 || h < 4 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            begin_ocr(hwnd, p, r, vx, vy, shot_dc);
            LRESULT(0)
        }
        WM_APP_SCANALL => {
            // "Tüm ekranı tara": butonun bulunduğu monitörün tamamı
            let s = &*p;
            if !s.busy && !s.dragging {
                if let Some(m) = button::button_monitor() {
                    let (vx, vy, shot_dc) = (s.vx, s.vy, s.shot_dc);
                    let r = RECT {
                        left: m.left - vx,
                        top: m.top - vy,
                        right: m.right - vx,
                        bottom: m.bottom - vy,
                    };
                    (*p).start = POINT { x: r.left, y: r.top };
                    (*p).cur = POINT { x: r.right, y: r.bottom };
                    begin_ocr(hwnd, p, r, vx, vy, shot_dc);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            if !(*p).busy {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 == VK_ESCAPE.0 as usize && !(*p).busy {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if SEL_HWND.load(Ordering::Relaxed) == hwnd.0 as isize {
                SEL_HWND.store(0, Ordering::Relaxed);
            }
            post_glow_refresh();
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(p));
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Seçimi kilitler ve bölgeyi arka planda OCR'a gönderir.
unsafe fn begin_ocr(hwnd: HWND, p: *mut Selection, r: RECT, vx: i32, vy: i32, shot_dc: HDC) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    (*p).busy = true;
    if let Ok(c) = LoadCursorW(None, IDC_WAIT) {
        SetCursor(c);
    }
    let _ = InvalidateRect(hwnd, None, false);
    let region = RECT {
        left: r.left + vx,
        top: r.top + vy,
        right: r.right + vx,
        bottom: r.bottom + vy,
    };
    button::button_set_mode(BtnMode::Busy);
    button::button_avoid(vec![region]);

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096) as f32;
    let longest = w.max(h) as f32;
    let scale = if longest > max_dim { max_dim / longest } else { 1.0 };
    let Some((pixels, ow, oh)) = crop(shot_dc, r, scale) else {
        let _ = DestroyWindow(hwnd);
        return;
    };
    std::thread::spawn(move || ocr_thread(pixels, ow, oh, scale, region));
}

/// Seçili bölgeyi (isteğe bağlı ölçekleyerek) OCR için hazırlanmış BGRA8
/// piksel dizisine kopyalar: gri tona çevirir, koyu zeminli ise renkleri ters çevirir.
unsafe fn crop(src: HDC, r: RECT, scale: f32) -> Option<(Vec<u8>, i32, i32)> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let ow = ((w as f32) * scale).round().max(1.0) as i32;
    let oh = ((h as f32) * scale).round().max(1.0) as i32;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ow,
            biHeight: -oh, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(src, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        let _ = DeleteObject(dib);
        return None;
    }
    let dc = CreateCompatibleDC(src);
    let old = SelectObject(dc, dib);
    if ow == w && oh == h {
        let _ = BitBlt(dc, 0, 0, w, h, src, r.left, r.top, SRCCOPY);
    } else {
        SetStretchBltMode(dc, HALFTONE);
        let _ = SetBrushOrgEx(dc, 0, 0, None);
        let _ = StretchBlt(dc, 0, 0, ow, oh, src, r.left, r.top, w, h, SRCCOPY);
    }
    let _ = GdiFlush();
    let len = (ow as usize) * (oh as usize) * 4;
    let mut pixels = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    let _ = DeleteObject(dib);

    prepare_for_ocr(&mut pixels);
    Some((pixels, ow, oh))
}

/// Gri ton + koyu temada ters çevirme (açık zemin üzerinde koyu yazı OCR'da daha iyi okunur).
fn prepare_for_ocr(pixels: &mut [u8]) {
    let mut sum: u64 = 0;
    for px in pixels.chunks_exact_mut(4) {
        let g = ((px[2] as u32 * 299 + px[1] as u32 * 587 + px[0] as u32 * 114) / 1000) as u8;
        px[0] = g;
        px[1] = g;
        px[2] = g;
        px[3] = 255;
        sum += g as u64;
    }
    let n = (pixels.len() / 4).max(1) as u64;
    if sum / n < 128 {
        for px in pixels.chunks_exact_mut(4) {
            let v = 255 - px[0];
            px[0] = v;
            px[1] = v;
            px[2] = v;
        }
    }
}

// ───────────────────────────── OCR ──────────────────────────────

/// Seçim alanına göre (istemci koordinatı) kelime kutusu.
struct OcrWord {
    text: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

struct OcrDone {
    lines: Vec<Vec<OcrWord>>,
    error: Option<String>,
    region: RECT,
}

fn ocr_thread(pixels: Vec<u8>, w: i32, h: i32, scale: f32, region: RECT) {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let (lines, error) = match ocr_adaptive(pixels, w, h, scale) {
        Ok(l) => (l, None),
        Err(e) => (Vec::new(), Some(format!("OCR hatası: {}", e.message()))),
    };
    unsafe {
        RoUninitialize();
        let done = Box::into_raw(Box::new(OcrDone { lines, error, region }));
        let main = to_hwnd(MAIN_HWND.load(Ordering::Relaxed));
        if PostMessageW(main, WM_APP_OCR, WPARAM(0), LPARAM(done as isize)).is_err() {
            drop(Box::from_raw(done));
        }
    }
}

/// Önce gerçek boyutta okur (normal yazıda en doğru sonuç bu). Yazı küçükse
/// veya hiç metin çıkmadıysa görüntüyü 2 kat büyütüp tekrar dener.
/// Dönen koordinatlar seçim alanına göredir (ekran pikseli).
fn ocr_adaptive(pixels: Vec<u8>, w: i32, h: i32, scale: f32) -> Result<Vec<Vec<OcrWord>>> {
    const SMALL_TEXT_PX: f32 = 18.0;
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096) as i32;
    let can_upscale = w.max(h) * 2 <= max_dim;
    let big = if can_upscale { Some(upscale2x(&pixels, w, h)) } else { None };

    let mut lines = run_ocr(pixels, w, h)?;
    let mut used_scale = scale;
    if let Some(big) = big {
        let median = median_height(&lines);
        if lines.is_empty() || median < SMALL_TEXT_PX {
            let big_lines = run_ocr(big, w * 2, h * 2)?;
            let count = |l: &Vec<Vec<OcrWord>>| l.iter().map(|x| x.len()).sum::<usize>();
            if count(&big_lines) >= count(&lines) {
                lines = big_lines;
                used_scale = scale * 2.0;
            }
        }
    }
    for word in lines.iter_mut().flatten() {
        word.x /= used_scale;
        word.y /= used_scale;
        word.w /= used_scale;
        word.h /= used_scale;
    }
    Ok(lines)
}

fn median_height(lines: &[Vec<OcrWord>]) -> f32 {
    let mut hs: Vec<f32> = lines.iter().flatten().map(|w| w.h).collect();
    if hs.is_empty() {
        return 0.0;
    }
    hs.sort_by(|a, b| a.total_cmp(b));
    hs[hs.len() / 2]
}

/// Gri tonlu BGRA görüntüyü çift doğrusal (bilinear) olarak 2 kat büyütür.
fn upscale2x(src: &[u8], w: i32, h: i32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let (ow, oh) = (w * 2, h * 2);
    let mut out = vec![255u8; ow * oh * 4];
    let at = |x: usize, y: usize| src[(y * w + x) * 4] as f32;
    for oy in 0..oh {
        let fy = ((oy as f32 + 0.5) / 2.0 - 0.5).max(0.0);
        let y0 = (fy as usize).min(h - 1);
        let y1 = (y0 + 1).min(h - 1);
        let ty = fy - y0 as f32;
        for ox in 0..ow {
            let fx = ((ox as f32 + 0.5) / 2.0 - 0.5).max(0.0);
            let x0 = (fx as usize).min(w - 1);
            let x1 = (x0 + 1).min(w - 1);
            let tx = fx - x0 as f32;
            let top = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
            let bot = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
            let v = (top * (1.0 - ty) + bot * ty).round() as u8;
            let i = (oy * ow + ox) * 4;
            out[i] = v;
            out[i + 1] = v;
            out[i + 2] = v;
        }
    }
    out
}

fn make_engine() -> Result<OcrEngine> {
    if let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(e);
    }
    let langs = OcrEngine::AvailableRecognizerLanguages()?;
    if langs.Size()? > 0 {
        return OcrEngine::TryCreateFromLanguage(&langs.GetAt(0)?);
    }
    Err(Error::new(
        E_FAIL,
        "Yüklü OCR dili bulunamadı. Ayarlar > Saat ve dil > Dil bölümünden bir dil (OCR özelliğiyle) ekleyin.",
    ))
}

/// Satırları ve her kelimenin OCR görüntüsündeki kutusunu döndürür.
fn run_ocr(pixels: Vec<u8>, w: i32, h: i32) -> Result<Vec<Vec<OcrWord>>> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(&pixels)?;
    drop(pixels);
    let buffer = writer.DetachBuffer()?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        w,
        h,
        BitmapAlphaMode::Ignore,
    )?;
    let engine = make_engine()?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;

    let mut lines = Vec::new();
    for line in result.Lines()? {
        let mut words = Vec::new();
        for word in line.Words()? {
            let r = word.BoundingRect()?;
            words.push(OcrWord {
                text: word.Text()?.to_string_lossy(),
                x: r.X,
                y: r.Y,
                w: r.Width,
                h: r.Height,
            });
        }
        if !words.is_empty() {
            lines.push(words);
        }
    }
    Ok(lines)
}

// ─────────────────────────── result window ──────────────────────

/// Ekrana yerleştirilmiş tek bir metin satırı.
struct RLine {
    rect: RECT,       // kutu
    light: bool,      // zemin koyu → açık kutu + koyu yazı
    font: HFONT,
    #[allow(dead_code)] // testlerde kullanılıyor
    font_px: i32,
    chars: Vec<char>,
    xs: Vec<i32>,     // karakter sınırları (chars.len() + 1)
    wide: Vec<u16>,
    dx: Vec<i32>,     // ExtTextOutW için UTF-16 birimi başına ilerleme
    text_y: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
struct Pos {
    line: usize,
    col: usize,
}

struct ResultWin {
    w: i32,
    h: i32,
    bg_dc: HDC,
    bg_bmp: HBITMAP,
    bg_old: HGDIOBJ,
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_old: HGDIOBJ,
    sel_brush: HBRUSH,
    hover_brush: HBRUSH,
    light_brush: HBRUSH,
    sel_light_brush: HBRUSH,
    lines: Vec<RLine>,
    anchor: Pos,
    caret: Pos,
    dragging: bool,
    hover: Option<usize>, // fare altındaki satır
    tracking: bool,       // WM_MOUSELEAVE takibi
    copied_brush: HBRUSH, // sağ tıkla kopyalanınca kısa süre yeşil çerçeve
    copied: bool,
    origin: POINT, // pencerenin ekran konumu
}

impl Drop for ResultWin {
    fn drop(&mut self) {
        unsafe {
            for l in &self.lines {
                let _ = DeleteObject(l.font);
            }
            SelectObject(self.bg_dc, self.bg_old);
            let _ = DeleteObject(self.bg_bmp);
            let _ = DeleteDC(self.bg_dc);
            SelectObject(self.back_dc, self.back_old);
            let _ = DeleteObject(self.back_bmp);
            let _ = DeleteDC(self.back_dc);
            let _ = DeleteObject(self.sel_brush);
            let _ = DeleteObject(self.hover_brush);
            let _ = DeleteObject(self.light_brush);
            let _ = DeleteObject(self.sel_light_brush);
            let _ = DeleteObject(self.copied_brush);
        }
    }
}

impl ResultWin {
    fn range(&self) -> (Pos, Pos) {
        if self.anchor <= self.caret {
            (self.anchor, self.caret)
        } else {
            (self.caret, self.anchor)
        }
    }

    fn cols(&self, l: usize, a: Pos, b: Pos) -> (usize, usize) {
        let n = self.lines[l].chars.len();
        let c0 = if l == a.line { a.col.min(n) } else { 0 };
        let c1 = if l == b.line { b.col.min(n) } else { n };
        (c0, c1)
    }

    fn selected_text(&self) -> String {
        let (a, b) = self.range();
        let mut s = String::new();
        if self.lines.is_empty() {
            return s;
        }
        for l in a.line..=b.line {
            let (c0, c1) = self.cols(l, a, b);
            if c1 > c0 {
                s.extend(&self.lines[l].chars[c0..c1]);
            }
            if l < b.line {
                s.push_str("\r\n");
            }
        }
        s
    }

    fn select_all(&mut self) {
        if let Some(last) = self.lines.len().checked_sub(1) {
            self.anchor = Pos::default();
            self.caret = Pos { line: last, col: self.lines[last].chars.len() };
        }
    }

    fn over_text(&self, x: i32, y: i32) -> bool {
        self.line_at(x, y).is_some()
    }

    fn line_at(&self, x: i32, y: i32) -> Option<usize> {
        self.lines
            .iter()
            .position(|l| x >= l.rect.left && x < l.rect.right && y >= l.rect.top && y < l.rect.bottom)
    }

    /// Fare konumuna en yakın satır/karakter.
    fn hit(&self, x: i32, y: i32) -> Option<Pos> {
        let dist = |r: &RECT| {
            let dx = if x < r.left { r.left - x } else if x > r.right { x - r.right } else { 0 };
            let dy = if y < r.top { r.top - y } else if y > r.bottom { y - r.bottom } else { 0 };
            dy * 4 + dx
        };
        let (li, ln) = self.lines.iter().enumerate().min_by_key(|(_, l)| dist(&l.rect))?;
        let n = ln.chars.len();
        let col = (0..n).find(|&i| x < (ln.xs[i] + ln.xs[i + 1]) / 2).unwrap_or(n);
        Some(Pos { line: li, col })
    }

    fn select_word(&mut self, p: Pos) {
        let chars = &self.lines[p.line].chars;
        let mut a = p.col.min(chars.len());
        let mut b = a;
        while a > 0 && chars[a - 1] != ' ' {
            a -= 1;
        }
        while b < chars.len() && chars[b] != ' ' {
            b += 1;
        }
        self.anchor = Pos { line: p.line, col: a };
        self.caret = Pos { line: p.line, col: b };
    }

    unsafe fn paint(&self, hdc: HDC) {
        let dc = self.back_dc;
        let _ = BitBlt(dc, 0, 0, self.w, self.h, self.bg_dc, 0, 0, SRCCOPY);
        SetBkMode(dc, TRANSPARENT);
        let black = HBRUSH(GetStockObject(BLACK_BRUSH).0);
        let (a, b) = self.range();
        let has_sel = a != b;
        let mut prev_font = HGDIOBJ::default();
        for (li, ln) in self.lines.iter().enumerate() {
            FillRect(dc, &ln.rect, if ln.light { self.light_brush } else { black });
            SetTextColor(dc, COLORREF(if ln.light { 0x00141414 } else { 0x00FFFFFF }));
            if has_sel && li >= a.line && li <= b.line {
                let (c0, c1) = self.cols(li, a, b);
                if c1 > c0 {
                    let r = RECT {
                        left: ln.xs[c0],
                        top: ln.rect.top + 1,
                        right: ln.xs[c1],
                        bottom: ln.rect.bottom - 1,
                    };
                    FillRect(dc, &r, if ln.light { self.sel_light_brush } else { self.sel_brush });
                }
            }
            if ln.wide.is_empty() {
                continue;
            }
            let old = SelectObject(dc, ln.font);
            if prev_font.is_invalid() {
                prev_font = old;
            }
            let _ = ExtTextOutW(
                dc,
                ln.xs[0],
                ln.text_y,
                ETO_OPTIONS(0),
                None,
                PCWSTR(ln.wide.as_ptr()),
                ln.wide.len() as u32,
                Some(ln.dx.as_ptr()),
            );
        }
        if !prev_font.is_invalid() {
            SelectObject(dc, prev_font);
        }
        if let Some(hl) = self.hover.filter(|&i| i < self.lines.len()) {
            let mut r = self.lines[hl].rect;
            let br = if self.copied { self.copied_brush } else { self.hover_brush };
            FrameRect(dc, &r, br);
            r.left += 1;
            r.top += 1;
            r.right -= 1;
            r.bottom -= 1;
            FrameRect(dc, &r, br);
        }
        let _ = BitBlt(hdc, 0, 0, self.w, self.h, dc, 0, 0, SRCCOPY);
    }
}

unsafe fn make_font(px: i32) -> HFONT {
    let mut lf = LOGFONTW {
        lfHeight: -px.max(6),
        lfWeight: 400,
        lfCharSet: DEFAULT_CHARSET,
        lfQuality: CLEARTYPE_QUALITY,
        ..Default::default()
    };
    for (i, c) in "Segoe UI".encode_utf16().enumerate() {
        lf.lfFaceName[i] = c;
    }
    CreateFontIndirectW(&lf)
}

/// Satırın font boyutunu bulur. OCR kutusu yalnızca harflerin mürekkep yüksekliğini
/// verir (font boyutundan ~%25 küçük), bu yüzden boyutu kelime genişliklerini
/// orijinalle eşleyecek şekilde seçeriz; yükseklik sadece makul aralığı sınırlar.
unsafe fn fit_font_px(dc: HDC, words: &[OcrWord]) -> i32 {
    let mut hs: Vec<f32> = words.iter().map(|w| w.h).collect();
    hs.sort_by(|a, b| a.total_cmp(b));
    let ink = hs[hs.len() / 2].max(4.0);
    let guess = (ink * 1.33).round() as i32;
    let probe = make_font(guess);
    let old = SelectObject(dc, probe);
    let (mut natural, mut boxed) = (0f32, 0f32);
    for w in words {
        let ww: Vec<u16> = w.text.encode_utf16().collect();
        if ww.is_empty() {
            continue;
        }
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &ww, &mut size);
        natural += size.cx as f32;
        boxed += w.w;
    }
    SelectObject(dc, old);
    let _ = DeleteObject(probe);
    if natural <= 0.0 {
        return guess;
    }
    let px = guess as f32 * (boxed / natural);
    px.clamp(ink * 0.95, ink * 2.0).round() as i32
}

/// OCR kelimelerinden ekrana yerleşmiş satırları hesaplar. Her kelime kendi
/// kutusuna yatayda gerilerek/sıkıştırılarak oturtulur.
unsafe fn build_lines(dc: HDC, lines: &[Vec<OcrWord>]) -> Vec<RLine> {
    let mut out = Vec::with_capacity(lines.len());
    for words in lines {
        let font_px = fit_font_px(dc, words);
        let font = make_font(font_px);
        let old = SelectObject(dc, font);
        let mut tm = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut tm);

        let mut chars: Vec<char> = Vec::new();
        let mut xs: Vec<i32> = Vec::new();
        let mut boxr = RECT { left: i32::MAX, top: i32::MAX, right: i32::MIN, bottom: i32::MIN };

        for word in words {
            let l = word.x.round() as i32;
            let r = (word.x + word.w).round() as i32;
            boxr.left = boxr.left.min(l);
            boxr.right = boxr.right.max(r);
            boxr.top = boxr.top.min(word.y.round() as i32);
            boxr.bottom = boxr.bottom.max((word.y + word.h).round() as i32);

            let start = match xs.last() {
                None => {
                    xs.push(l);
                    l
                }
                Some(&prev) => {
                    // kelimeler arası boşluk karakteri
                    let s = l.max(prev);
                    chars.push(' ');
                    xs.push(s);
                    s
                }
            };
            let ww: Vec<u16> = word.text.encode_utf16().collect();
            if ww.is_empty() {
                continue;
            }
            let mut cum = vec![0i32; ww.len()];
            let mut size = SIZE::default();
            let _ = GetTextExtentExPointW(
                dc,
                PCWSTR(ww.as_ptr()),
                ww.len() as i32,
                0,
                None,
                Some(cum.as_mut_ptr()),
                &mut size,
            );
            let natural = cum.last().copied().unwrap_or(1).max(1) as f32;
            let sx = (r - start).max(1) as f32 / natural;
            let mut u = 0usize;
            for ch in word.text.chars() {
                u += ch.len_utf16();
                chars.push(ch);
                xs.push(start + (cum[u - 1] as f32 * sx).round() as i32);
            }
        }
        SelectObject(dc, old);

        let mut wide = Vec::with_capacity(chars.len());
        let mut dx = Vec::with_capacity(chars.len());
        for (i, ch) in chars.iter().enumerate() {
            let mut buf = [0u16; 2];
            let s = ch.encode_utf16(&mut buf);
            wide.extend_from_slice(s);
            dx.push(xs[i + 1] - xs[i]);
            if s.len() == 2 {
                dx.push(0);
            }
        }

        boxr.left = boxr.left.min(xs[0]) - 3;
        boxr.right = boxr.right.max(*xs.last().unwrap()) + 3;
        let text_h = tm.tmHeight;
        let center = (boxr.top + boxr.bottom) / 2;
        boxr.top = boxr.top.min(center - text_h / 2) - 1;
        boxr.bottom = boxr.bottom.max(center + text_h / 2) + 1;

        out.push(RLine {
            rect: boxr,
            font,
            font_px,
            chars,
            xs,
            wide,
            dx,
            text_y: center - text_h / 2,
            light: false,
        });
    }
    out
}

/// BGRA görüntüde dikdörtgenin ortalama parlaklığı (0..255); her 2. piksel örneklenir.
fn mean_luma(px: &[u8], w: i32, h: i32, r: RECT) -> f32 {
    let (x0, x1) = (r.left.clamp(0, w), r.right.clamp(0, w));
    let (y0, y1) = (r.top.clamp(0, h), r.bottom.clamp(0, h));
    let (mut sum, mut n) = (0u64, 0u64);
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            let i = ((y * w + x) * 4) as usize;
            sum += (px[i + 2] as u64 * 299 + px[i + 1] as u64 * 587 + px[i] as u64 * 114) / 1000;
            n += 1;
        }
    }
    if n == 0 {
        255.0
    } else {
        sum as f32 / n as f32
    }
}

unsafe fn close_result() {
    let old = RESULT_HWND.swap(0, Ordering::Relaxed);
    if old != 0 {
        let _ = DestroyWindow(to_hwnd(old));
    }
}

/// Sonucu seçim alanının tam üstüne açar. `shot_dc` dondurulmuş ekran görüntüsüdür;
/// satır aralarında orijinal görüntü görünsün diye arkaplan olarak kullanılır.
unsafe fn show_result(d: &OcrDone, shot_dc: HDC, src_x: i32, src_y: i32) {
    close_result();

    let region_w = d.region.right - d.region.left;
    let region_h = d.region.bottom - d.region.top;
    let mut win_w = region_w;
    let mut win_h = region_h;

    // Metin yoksa / hata varsa: ortada tek satırlık bir mesaj
    let mut lines_src: Vec<Vec<OcrWord>> = Vec::new();
    let message = match (&d.error, d.lines.is_empty()) {
        (Some(e), _) => Some(e.clone()),
        (None, true) => Some("(Metin bulunamadı)".to_string()),
        _ => None,
    };
    if let Some(msg) = &message {
        let px = 18;
        let mdc = CreateCompatibleDC(None);
        let f = make_font(px);
        let old = SelectObject(mdc, f);
        let wide: Vec<u16> = msg.encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(mdc, &wide, &mut size);
        SelectObject(mdc, old);
        let _ = DeleteObject(f);
        let _ = DeleteDC(mdc);
        win_w = win_w.max(size.cx + 24);
        win_h = win_h.max(px + 20);
        lines_src.push(vec![OcrWord {
            text: msg.clone(),
            x: ((win_w - size.cx) / 2) as f32,
            y: ((win_h - px) / 2) as f32,
            w: size.cx as f32,
            h: px as f32,
        }]);
    }
    let src_lines: &[Vec<OcrWord>] = if message.is_some() { &lines_src } else { &d.lines };

    let screen = GetDC(None);
    let bg_dc = CreateCompatibleDC(screen);
    let bg_bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: win_w,
            biHeight: -win_h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bg_bits: *mut c_void = std::ptr::null_mut();
    let bg_bmp = CreateDIBSection(screen, &bg_bmi, DIB_RGB_COLORS, &mut bg_bits, None, 0)
        .unwrap_or_else(|_| CreateCompatibleBitmap(screen, win_w, win_h));
    let bg_old = SelectObject(bg_dc, bg_bmp);
    let _ = PatBlt(bg_dc, 0, 0, win_w, win_h, BLACKNESS);
    let _ = BitBlt(bg_dc, 0, 0, region_w, region_h, shot_dc, src_x, src_y, SRCCOPY);
    let back_dc = CreateCompatibleDC(screen);
    let back_bmp = CreateCompatibleBitmap(screen, win_w, win_h);
    let back_old = SelectObject(back_dc, back_bmp);
    ReleaseDC(None, screen);

    let mut lines = build_lines(back_dc, src_lines);
    // Satırın altındaki zemin koyuysa açık kutu kullan (ekran görüntüsü zaten bellekte, çok ucuz)
    if !bg_bits.is_null() {
        let _ = GdiFlush();
        let px = std::slice::from_raw_parts(bg_bits as *const u8, (win_w * win_h * 4) as usize);
        for ln in lines.iter_mut() {
            ln.light = mean_luma(px, win_w, win_h, ln.rect) < 110.0;
        }
    }
    let ox = d.region.left - (win_w - region_w) / 2;
    let oy = d.region.top - (win_h - region_h) / 2;
    let state = Box::new(ResultWin {
        w: win_w,
        h: win_h,
        bg_dc,
        bg_bmp,
        bg_old,
        back_dc,
        back_bmp,
        back_old,
        sel_brush: CreateSolidBrush(COLORREF(0x00D77800)), // mavi seçim (BGR)
        hover_brush: CreateSolidBrush(COLORREF(0x00FFA03A)), // açık mavi çerçeve
        light_brush: CreateSolidBrush(COLORREF(0x00F4F4F4)), // açık kutu
        sel_light_brush: CreateSolidBrush(COLORREF(0x00FFCC99)), // açık kutuda seçim
        lines,
        anchor: Pos::default(),
        caret: Pos::default(),
        dragging: false,
        hover: None,
        tracking: false,
        copied_brush: CreateSolidBrush(COLORREF(0x0078DC5A)), // yeşil
        copied: false,
        origin: POINT { x: ox, y: oy },
    });
    let raw = Box::into_raw(state);

    let hwnd = match CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        w!("EkranOcrResult"),
        w!("Ekran OCR"),
        WS_POPUP,
        ox,
        oy,
        win_w,
        win_h,
        None,
        None,
        hinst(),
        Some(raw as *const c_void),
    ) {
        Ok(h) => h,
        Err(_) => {
            drop(Box::from_raw(raw));
            return;
        }
    };
    RESULT_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);
    overlay::glow_show(hinst());
    let boxes: Vec<RECT> = (*raw)
        .lines
        .iter()
        .map(|l| RECT {
            left: l.rect.left + ox,
            top: l.rect.top + oy,
            right: l.rect.right + ox,
            bottom: l.rect.bottom + oy,
        })
        .collect();
    let mon = MonitorFromRect(&d.region, MONITOR_DEFAULTTONEAREST);
    button::button_show(hinst(), Some(mon), BtnMode::Copy, boxes);
}

unsafe fn set_clipboard(hwnd: HWND, text: &str) {
    if text.is_empty() {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    if OpenClipboard(hwnd).is_err() {
        return;
    }
    let _ = EmptyClipboard();
    if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
        let p = GlobalLock(mem) as *mut u16;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            let _ = GlobalUnlock(mem);
            if SetClipboardData(CF_UNICODETEXT, HANDLE(mem.0)).is_err() {
                let _ = GlobalFree(mem);
            }
        } else {
            let _ = GlobalFree(mem);
        }
    }
    let _ = CloseClipboard();
}

unsafe fn copy_selection_or_all(hwnd: HWND, s: &mut ResultWin) {
    let mut text = s.selected_text();
    if text.is_empty() {
        let (a, c) = (s.anchor, s.caret);
        s.select_all();
        text = s.selected_text();
        s.anchor = a;
        s.caret = c;
    }
    set_clipboard(hwnd, &text);
}

unsafe extern "system" fn result_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = result_proc_inner(hwnd, msg, wp, lp);
    // Seçim değişmiş olabilir: "Seçileni kopyala" bölümünü göster/gizle
    if matches!(
        msg,
        WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_KEYDOWN | WM_RBUTTONUP
    ) && RESULT_HWND.load(Ordering::Relaxed) == hwnd.0 as isize
    {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ResultWin;
        if !p.is_null() {
            button::button_set_selection((*p).anchor != (*p).caret);
        }
    }
    r
}

unsafe fn result_proc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lp.0 as *const CREATESTRUCTW;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ResultWin;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            (*p).paint(hdc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if loword(lp.0 as usize) == HTCLIENT {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let id = if (*p).over_text(pt.x, pt.y) { IDC_IBEAM } else { IDC_ARROW };
                if let Ok(c) = LoadCursorW(None, id) {
                    SetCursor(c);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            let pt = mouse_pt(lp);
            let s = &mut *p;
            if let Some(pos) = s.hit(pt.x, pt.y) {
                s.dragging = true;
                if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                    s.caret = pos;
                } else {
                    s.anchor = pos;
                    s.caret = pos;
                }
                s.dragging = true;
                SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let pt = mouse_pt(lp);
            let s = &mut *p;
            if let Some(pos) = s.hit(pt.x, pt.y) {
                s.select_word(pos);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let s = &mut *p;
            if !s.tracking {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                s.tracking = TrackMouseEvent(&mut tme).is_ok();
            }
            let pt = mouse_pt(lp);
            let hv = s.line_at(pt.x, pt.y);
            if hv != s.hover {
                s.hover = hv;
                s.copied = false;
                // Kutu "Tümünü kopyala" butonunun altında kalıyorsa butonu kaçır
                if let Some(li) = hv {
                    let r = s.lines[li].rect;
                    let o = s.origin;
                    button::button_dodge(RECT {
                        left: r.left + o.x,
                        top: r.top + o.y,
                        right: r.right + o.x,
                        bottom: r.bottom + o.y,
                    });
                }
                let _ = KillTimer(hwnd, COPIED_TIMER);
                let _ = InvalidateRect(hwnd, None, false);
            }
            if s.dragging {
                if let Some(pos) = s.hit(pt.x, pt.y) {
                    if pos != s.caret {
                        s.caret = pos;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if (*p).dragging {
                (*p).dragging = false;
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let s = &mut *p;
            s.tracking = false;
            if !s.dragging && s.hover.is_some() {
                s.hover = None;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_COPYSEL => {
            set_clipboard(hwnd, &(*p).selected_text());
            LRESULT(0)
        }
        WM_APP_COPYALL => {
            let s = &mut *p;
            s.select_all();
            set_clipboard(hwnd, &s.selected_text());
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == COPIED_TIMER => {
            let _ = KillTimer(hwnd, COPIED_TIMER);
            (*p).copied = false;
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_RBUTTONUP if (*p).line_at(mouse_pt(lp).x, mouse_pt(lp).y).is_some() => {
            // Sağ tık = fare altındaki kutunun tüm metnini kopyala
            let pt = mouse_pt(lp);
            let s = &mut *p;
            let li = s.line_at(pt.x, pt.y).unwrap();
            let text: String = s.lines[li].chars.iter().collect();
            set_clipboard(hwnd, text.trim());
            s.hover = Some(li);
            s.copied = true;
            let _ = InvalidateRect(hwnd, None, false);
            SetTimer(hwnd, COPIED_TIMER, 1000, None);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let Ok(menu) = CreatePopupMenu() else { return LRESULT(0) };
            let has_sel = (*p).anchor != (*p).caret;
            let _ = AppendMenuW(
                menu,
                if has_sel { MF_STRING } else { MF_STRING | MF_GRAYED },
                1,
                w!("Kopyala\tCtrl+C"),
            );
            let _ = AppendMenuW(menu, MF_STRING, 2, w!("Tümünü kopyala"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 3, w!("Kapat\tEsc"));
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            match cmd.0 {
                1 => set_clipboard(hwnd, &(*p).selected_text()),
                2 => {
                    let s = &mut *p;
                    s.select_all();
                    set_clipboard(hwnd, &s.selected_text());
                    let _ = InvalidateRect(hwnd, None, false);
                }
                3 => close_result(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            if wp.0 == VK_ESCAPE.0 as usize {
                close_result();
            } else if ctrl && wp.0 == b'A' as usize {
                (*p).select_all();
                let _ = InvalidateRect(hwnd, None, false);
            } else if ctrl && (wp.0 == b'C' as usize || wp.0 == VK_INSERT.0 as usize) {
                copy_selection_or_all(hwnd, &mut *p);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if loword(wp.0) == WA_INACTIVE && RESULT_HWND.load(Ordering::Relaxed) == hwnd.0 as isize
            {
                close_result();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = RESULT_HWND.compare_exchange(
                hwnd.0 as isize,
                0,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            post_glow_refresh();
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(p));
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verilen renklerle metin çizip OCR'dan geçirir.
    unsafe fn render_and_ocr(text: &str, bg: COLORREF, fg: COLORREF) -> Vec<Vec<OcrWord>> {
        render_and_ocr_px(text, bg, fg, 24)
    }

    unsafe fn render_and_ocr_px(text: &str, bg: COLORREF, fg: COLORREF, font_px: i32) -> Vec<Vec<OcrWord>> {
        let (w, h) = (700, 60);
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bmp);
        ReleaseDC(None, screen);
        let br = CreateSolidBrush(bg);
        FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, br);
        let _ = DeleteObject(br);
        let f = make_font(font_px);
        let of = SelectObject(dc, f);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, fg);
        let mut s: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT { left: 10, top: 10, right: w - 10, bottom: h - 10 };
        DrawTextW(dc, &mut s, &mut rc, DT_NOPREFIX);
        SelectObject(dc, of);
        let _ = DeleteObject(f);
        let (px, ow, oh) = crop(dc, RECT { left: 0, top: 0, right: w, bottom: h }, 1.0).unwrap();
        SelectObject(dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
        ocr_adaptive(px, ow, oh, 1.0).unwrap()
    }

    fn joined(lines: &[Vec<OcrWord>]) -> String {
        lines
            .iter()
            .map(|l| l.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn ocr_light_theme() {
        let lines = unsafe {
            render_and_ocr("Merhaba dünya, çalışıyor şimdi", COLORREF(0xFFFFFF), COLORREF(0))
        };
        let t = joined(&lines);
        println!("light: {t:?}");
        assert!(t.contains("Merhaba"));
        let px = unsafe {
            let dc = CreateCompatibleDC(None);
            let l = build_lines(dc, &lines);
            let _ = DeleteDC(dc);
            l[0].font_px
        };
        println!("fitted font px = {px} (original 24)");
        assert!((21..=27).contains(&px));
    }

    #[test]
    fn ocr_dark_theme() {
        let lines = unsafe {
            render_and_ocr("Selam, Barış. Başlamaya hazır mısın?", COLORREF(0x212121), COLORREF(0xF0F0F0))
        };
        let t = joined(&lines);
        println!("dark: {t:?}");
        assert!(t.contains("Selam,"));
    }

    #[test]
    fn ocr_small_dark_text() {
        let lines = unsafe {
            render_and_ocr_px("Yakın zamanlılar Konuşma Cesareti Geliştirme", COLORREF(0x171717), COLORREF(0xE0E0E0), 12)
        };
        let t = joined(&lines);
        println!("small: {t:?} median_h={}", median_height(&lines));
        assert!(t.contains("Cesareti"));
    }

    #[test]
    fn luma_detects_dark_background() {
        let (w, h) = (20, 10);
        let mut px = vec![255u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..10 {
                let i = ((y * w + x) * 4) as usize;
                px[i] = 30;
                px[i + 1] = 30;
                px[i + 2] = 30;
            }
        }
        let dark = RECT { left: 0, top: 0, right: 10, bottom: 10 };
        let light = RECT { left: 10, top: 0, right: 20, bottom: 10 };
        assert!(mean_luma(&px, w, h, dark) < 110.0);
        assert!(mean_luma(&px, w, h, light) > 200.0);
        // ekran dışına taşan kutu güvenli
        assert!(mean_luma(&px, w, h, RECT { left: -5, top: -5, right: 50, bottom: 50 }) > 0.0);
    }

    #[test]
    fn layout_and_selection() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let words = vec![vec![
                OcrWord { text: "Selam,".into(), x: 10.0, y: 10.0, w: 60.0, h: 20.0 },
                OcrWord { text: "Barış".into(), x: 80.0, y: 10.0, w: 50.0, h: 20.0 },
            ]];
            let lines = build_lines(dc, &words);
            let ln = &lines[0];
            assert_eq!(ln.chars.len() + 1, ln.xs.len());
            assert_eq!(ln.xs[0], 10);
            assert_eq!(*ln.xs.last().unwrap(), 130);
            assert_eq!(ln.xs[6], 70); // "Selam," sonu
            assert_eq!(ln.xs[7], 80); // boşluk sonu = "Barış" başı
            let mut rw = ResultWin {
                w: 0,
                h: 0,
                bg_dc: HDC::default(),
                bg_bmp: HBITMAP::default(),
                bg_old: HGDIOBJ::default(),
                back_dc: HDC::default(),
                back_bmp: HBITMAP::default(),
                back_old: HGDIOBJ::default(),
                sel_brush: HBRUSH::default(),
                hover_brush: HBRUSH::default(),
                light_brush: HBRUSH::default(),
                sel_light_brush: HBRUSH::default(),
                lines,
                anchor: Pos::default(),
                caret: Pos::default(),
                dragging: false,
                hover: None,
                tracking: false,
                copied_brush: HBRUSH::default(),
                copied: false,
                origin: POINT::default(),
            };
            let p = rw.hit(100, 15).unwrap();
            rw.select_word(p);
            assert_eq!(rw.selected_text(), "Barış");
            rw.select_all();
            assert_eq!(rw.selected_text(), "Selam, Barış");
            assert_eq!(rw.line_at(100, 15), Some(0));
            assert_eq!(rw.line_at(500, 500), None);
            let _ = DeleteDC(dc);
        }
    }
}

