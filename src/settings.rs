//! Ayarlar: kayıt defteri (HKCU), Windows ile başlatma, kısayol adları,
//! tepsi ikonu çizimi ve "yeni kısayola basın" yakalama penceresi.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::overlay::{sd_rrect, sd_seg, Canvas, Rgba, BLUE};

const APP_KEY: PCWSTR = w!("Software\\EkranOcr");
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("EkranOCR");
/// Windows "Başlangıç uygulamaları" onayı: ilk bayt 02 = izinli, 03 = kapalı.
const APPROVED_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");

pub const CAPTURE_CLASS: PCWSTR = w!("EkranOcrHotkey");
/// Yakalama bitti: wParam = modifier (0 = iptal), lParam = sanal tuş.
pub const WM_APP_SETHOTKEY: u32 = WM_APP + 8;
pub static NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);

pub const DEFAULT_HOTKEY: (u32, u32) = (MOD_CONTROL.0 | MOD_SHIFT.0, b'O' as u32);

/// Menüdeki hazır kısayollar.
pub const PRESETS: [(u32, u32); 4] = [
    (MOD_CONTROL.0 | MOD_SHIFT.0, b'O' as u32),
    (MOD_CONTROL.0 | MOD_ALT.0, b'O' as u32),
    (MOD_ALT.0, b'Q' as u32),
    (MOD_WIN.0 | MOD_SHIFT.0, b'O' as u32),
];

// ─────────────────────────── kayıt defteri ───────────────────────

unsafe fn get_dword(name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut size = 4u32;
    let r = RegGetValueW(
        HKEY_CURRENT_USER,
        APP_KEY,
        name,
        RRF_RT_REG_DWORD,
        None,
        Some(&mut v as *mut u32 as *mut c_void),
        Some(&mut size),
    );
    (r == ERROR_SUCCESS).then_some(v)
}

unsafe fn set_dword(name: PCWSTR, v: u32) {
    let _ = RegSetKeyValueW(
        HKEY_CURRENT_USER,
        APP_KEY,
        name,
        REG_DWORD.0,
        Some(&v as *const u32 as *const c_void),
        4,
    );
}

/// Kayıtlı kısayol (yoksa varsayılan).
pub fn load_hotkey() -> (u32, u32) {
    unsafe {
        match (get_dword(w!("HotkeyMods")), get_dword(w!("HotkeyVk"))) {
            (Some(m), Some(v)) if v != 0 => (m, v),
            _ => DEFAULT_HOTKEY,
        }
    }
}

pub fn save_hotkey(mods: u32, vk: u32) {
    unsafe {
        set_dword(w!("HotkeyMods"), mods);
        set_dword(w!("HotkeyVk"), vk);
    }
}

/// Açılışta çağrılır: ilk çalıştırmada başlangıca ekler (varsayılan açık);
/// açıksa exe yolunu tazeler (program taşınmış olabilir). Kullanıcı kapattıysa dokunmaz.
pub fn init_autostart() {
    unsafe {
        if get_dword(w!("Initialized")).is_none() {
            set_autostart(true);
            set_dword(w!("Initialized"), 1);
        } else if autostart_enabled() {
            set_autostart(true);
        }
    }
}

/// Run kaydı var ve Windows onay listesinde kapatılmamış (03) ise açık sayılır.
pub fn autostart_enabled() -> bool {
    unsafe {
        let mut size = 0u32;
        let has_run =
            RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, Some(&mut size))
                == ERROR_SUCCESS;
        has_run && approval_flag() != Some(3)
    }
}

/// StartupApproved\Run içindeki ilk bayt (yoksa None).
unsafe fn approval_flag() -> Option<u8> {
    let mut buf = [0u8; 12];
    let mut size = buf.len() as u32;
    let r = RegGetValueW(
        HKEY_CURRENT_USER,
        APPROVED_KEY,
        RUN_VALUE,
        RRF_RT_REG_BINARY,
        None,
        Some(buf.as_mut_ptr() as *mut c_void),
        Some(&mut size),
    );
    (r == ERROR_SUCCESS && size > 0).then_some(buf[0])
}

/// Onay kaydını "izinli" (02 + 11 sıfır bayt, Windows'un kendi biçimi) yazar.
unsafe fn set_approved() {
    let mut data = [0u8; 12];
    data[0] = 2;
    let _ = RegSetKeyValueW(
        HKEY_CURRENT_USER,
        APPROVED_KEY,
        RUN_VALUE,
        REG_BINARY.0,
        Some(data.as_ptr() as *const c_void),
        data.len() as u32,
    );
}

pub fn set_autostart(on: bool) {
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let cmd = format!("\"{}\"", exe.display());
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                Some(wide.as_ptr() as *const c_void),
                (wide.len() * 2) as u32,
            );
            // Bazı sistemlerde onay kaydı olmayan girişler başlangıçta atlanıyor
            set_approved();
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, RUN_VALUE);
        }
    }
}

// ─────────────────────────── kısayol adları ──────────────────────

fn key_name(vk: u32) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).unwrap().to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        0x2C => "PrintScreen".into(),
        0x20 => "Space".into(),
        _ => unsafe {
            let sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
            let mut buf = [0u16; 64];
            let n = GetKeyNameTextW((sc << 16) as i32, &mut buf);
            if n > 0 {
                String::from_utf16_lossy(&buf[..n as usize])
            } else {
                format!("0x{vk:02X}")
            }
        },
    }
}

/// "Ctrl+Shift+O" gibi okunur ad.
pub fn hotkey_name(mods: u32, vk: u32) -> String {
    let mut s = mods_name(mods);
    s.push_str(&key_name(vk));
    s
}

/// "Ctrl+Shift+" gibi modifier öneki.
fn mods_name(mods: u32) -> String {
    let mut s = String::new();
    if mods & MOD_CONTROL.0 != 0 {
        s.push_str("Ctrl+");
    }
    if mods & MOD_ALT.0 != 0 {
        s.push_str("Alt+");
    }
    if mods & MOD_SHIFT.0 != 0 {
        s.push_str("Shift+");
    }
    if mods & MOD_WIN.0 != 0 {
        s.push_str("Win+");
    }
    s
}

// ───────────────────────────── ikon ──────────────────────────────

/// Mavi yuvarlak kare üzerinde beyaz tarama köşeleri + metin satırları.
/// (Exe simgesi `assets/icon.ico` bu çizimden üretilir; çalışma anında kullanılmaz.)
#[cfg_attr(not(test), allow(dead_code))]
pub fn render_icon(size: usize) -> Vec<u8> {
    let s = size as f32 / 32.0;
    let f = |v: f32| v * s;
    let mut c = Canvas::new(size, size);
    let half = size as f32 / 2.0;
    c.shade(Rgba(0.10, 0.45, 0.90, 1.0), |x, y| sd_rrect(x, y, half, half, half - 0.5, half - 0.5, f(7.0)));
    let white = Rgba(1.0, 1.0, 1.0, 1.0);
    let st = f(1.4);
    let (l, r, t, b, k) = (f(7.0), f(25.0), f(7.0), f(25.0), f(6.0));
    for (ax, ay, bx, by) in [
        (l, t, l + k, t), (l, t, l, t + k),
        (r, t, r - k, t), (r, t, r, t + k),
        (l, b, l + k, b), (l, b, l, b - k),
        (r, b, r - k, b), (r, b, r, b - k),
    ] {
        c.shade(white, |x, y| sd_seg(x, y, ax, ay, bx, by) - st);
    }
    // iki "metin" satırı
    c.shade(white, |x, y| sd_seg(x, y, f(11.5), f(13.5), f(20.5), f(13.5)) - f(1.3));
    c.shade(Rgba(0.75, 0.88, 1.0, 1.0), |x, y| sd_seg(x, y, f(11.5), f(18.5), f(17.5), f(18.5)) - f(1.3));
    let _ = BLUE;
    c.to_bgra()
}

/// Tepsi için HICON üretir (sistem küçük ikon boyutunda).
/// Tepsi ikonu: arka plansız, tek renk tarama köşeleri + metin satırları.
/// `light_taskbar` ise koyu, değilse beyaz çizilir.
pub fn render_tray_glyph(size: usize, light_taskbar: bool) -> Vec<u8> {
    let s = size as f32 / 16.0;
    let f = |v: f32| v * s;
    let mut c = Canvas::new(size, size);
    // Saf beyaz/siyah yerine yumuşak gri: görev çubuğundaki diğer simgelerle uyumlu
    let ink = if light_taskbar { Rgba(0.30, 0.30, 0.32, 1.0) } else { Rgba(0.72, 0.72, 0.74, 1.0) };
    let st = f(0.75);
    let (l, r, t, b, k) = (f(1.75), f(14.25), f(1.75), f(14.25), f(4.0));
    for (ax, ay, bx, by) in [
        (l, t, l + k, t), (l, t, l, t + k),
        (r, t, r - k, t), (r, t, r, t + k),
        (l, b, l + k, b), (l, b, l, b - k),
        (r, b, r - k, b), (r, b, r, b - k),
    ] {
        c.shade(ink, |x, y| sd_seg(x, y, ax, ay, bx, by) - st);
    }
    c.shade(ink, |x, y| sd_seg(x, y, f(5.25), f(6.5), f(10.75), f(6.5)) - f(0.7));
    c.shade(Rgba(ink.0, ink.1, ink.2, 0.7), |x, y| sd_seg(x, y, f(5.25), f(9.5), f(8.75), f(9.5)) - f(0.7));
    c.to_bgra()
}

/// Görev çubuğu açık temada mı? (HKCU ...\Themes\Personalize\SystemUsesLightTheme)
pub fn taskbar_is_light() -> bool {
    unsafe {
        let mut v = 0u32;
        let mut size = 4u32;
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut c_void),
            Some(&mut size),
        );
        r == ERROR_SUCCESS && v == 1
    }
}

pub unsafe fn make_tray_icon() -> HICON {
    let size = GetSystemMetrics(SM_CXSMICON).max(16) as usize;
    let mut px = render_tray_glyph(size, taskbar_is_light());
    // İkonlar düz (premultiplied olmayan) alfa bekler
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a > 0 && a < 255 {
            for ch in p.iter_mut().take(3) {
                *ch = ((*ch as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
    };
    std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len());
    let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
    let info = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(color);
    let _ = DeleteObject(mask);
    if icon.is_invalid() {
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    } else {
        icon
    }
}

// ───────────────────── kısayol yakalama penceresi ────────────────

pub unsafe fn open_capture(hinst: HINSTANCE) {
    let (w, h) = (380, 120);
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(mon, &mut mi);
    let wa = mi.rcWork;
    let x = wa.left + (wa.right - wa.left - w) / 2;
    let y = wa.top + (wa.bottom - wa.top - h) / 2;
    if let Ok(hwnd) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        CAPTURE_CLASS,
        w!("Kısayol belirle"),
        WS_POPUP | WS_BORDER,
        x,
        y,
        w,
        h,
        None,
        None,
        hinst,
        None,
    ) {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
    }
}

unsafe fn finish_capture(hwnd: HWND, mods: u32, vk: u32) {
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 1); // bitti: kapanırken tekrar iptal gönderme
    let n = HWND(NOTIFY_HWND.load(Ordering::Relaxed) as *mut c_void);
    let _ = PostMessageW(n, WM_APP_SETHOTKEY, WPARAM(mods as usize), LPARAM(vk as isize));
    let _ = DestroyWindow(hwnd);
}

fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

unsafe fn current_mods() -> u32 {
    let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
    let mut m = 0;
    if down(VK_CONTROL) {
        m |= MOD_CONTROL.0;
    }
    if down(VK_MENU) {
        m |= MOD_ALT.0;
    }
    if down(VK_SHIFT) {
        m |= MOD_SHIFT.0;
    }
    if down(VK_LWIN) || down(VK_RWIN) {
        m |= MOD_WIN.0;
    }
    m
}

pub unsafe extern "system" fn capture_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let bg = CreateSolidBrush(COLORREF(0x001C1A18));
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00F0F0F0));
            let font = GetStockObject(DEFAULT_GUI_FONT);
            let old = SelectObject(hdc, font);
            let mods = current_mods();
            let live = if mods != 0 { format!("\n\n{}…", mods_name(mods)) } else { String::new() };
            let text = format!("Yeni kısayola basın\n(örn. Ctrl+Shift+O)   Esc: iptal{live}");
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            rc.top += 22;
            DrawTextW(hdc, &mut wide, &mut rc, DT_CENTER | DT_NOPREFIX);
            SelectObject(hdc, old);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let vk = wp.0 as u32;
            let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if is_modifier(vk) {
                let _ = InvalidateRect(hwnd, None, true);
                return LRESULT(0);
            }
            // PrintScreen yalnızca tuş bırakılınca gelir
            if up && vk != VK_SNAPSHOT.0 as u32 {
                return LRESULT(0);
            }
            let mods = current_mods();
            if vk == VK_ESCAPE.0 as u32 && mods == 0 {
                finish_capture(hwnd, 0, 0);
                return LRESULT(0);
            }
            let fkey = (0x70..=0x87).contains(&vk) || vk == VK_SNAPSHOT.0 as u32;
            if mods != 0 || fkey {
                finish_capture(hwnd, mods, vk);
            }
            LRESULT(0)
        }
        WM_SYSCHAR | WM_CHAR => LRESULT(0),
        WM_ACTIVATE => {
            // Başka yere tıklanırsa iptal
            if (wp.0 & 0xffff) as u32 == WA_INACTIVE && GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                finish_capture(hwnd, 0, 0);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(hotkey_name(MOD_CONTROL.0 | MOD_SHIFT.0, b'O' as u32), "Ctrl+Shift+O");
        assert_eq!(hotkey_name(MOD_ALT.0, b'Q' as u32), "Alt+Q");
        assert_eq!(hotkey_name(MOD_WIN.0 | MOD_SHIFT.0, b'O' as u32), "Shift+Win+O");
        assert_eq!(hotkey_name(0, 0x78), "F9");
    }

    #[test]
    fn icon_renders() {
        let px = render_icon(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0); // köşe şeffaf
        assert!(px[(16 * 32 + 16) * 4 + 3] == 255);
    }

    #[test]
    fn tray_glyph_has_no_background() {
        for light in [false, true] {
            let px = render_tray_glyph(16, light);
            assert_eq!(px[(8 * 16 + 1) * 4 + 3], 0); // köşeler arası boş
            assert_eq!(px[(12 * 16 + 8) * 4 + 3], 0); // orta-alt boş
            assert!(px.chunks_exact(4).any(|p| p[3] > 200)); // çizgi var
        }
    }
}

#[cfg(test)]
mod preview {
    #[test]
    fn preview_icon() {
        let dir = std::env::var("PREVIEW_DIR").unwrap_or_default();
        if dir.is_empty() { return; }
        for s in [16usize, 20, 24, 32, 40, 48, 64, 128, 256] {
            std::fs::write(format!("{dir}/icon_{s}x{s}.bgra"), super::render_icon(s)).unwrap();
            std::fs::write(format!("{dir}/tray_dark_{s}x{s}.bgra"), super::render_tray_glyph(s, false)).unwrap();
            std::fs::write(format!("{dir}/tray_light_{s}x{s}.bgra"), super::render_tray_glyph(s, true)).unwrap();
        }
    }
}
