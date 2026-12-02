//! Görsel katmanlar: kenarları yumuşatılmış vektör ikonlar (SDF tabanlı mini
//! "SVG" çizici), fare-üstü rozeti, ekran kenarı mavi parlaması ve bunları
//! gösteren tıklama-geçirgen katmanlı (layered) pencereler.

use std::cell::RefCell;
use std::ffi::c_void;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

// ───────────────────────── vektör çizici ─────────────────────────

#[derive(Clone, Copy)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

pub const BLUE: Rgba = Rgba(0.23, 0.63, 1.0, 1.0);
pub const WHITE: Rgba = Rgba(0.95, 0.95, 0.97, 0.95);
pub const BG: Rgba = Rgba(0.09, 0.09, 0.11, 0.94);

/// Önceden çarpılmış (premultiplied) RGBA tuval.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Canvas { w, h, px: vec![[0.0; 4]; w * h] }
    }

    /// `sdf` < 0 olan bölgeyi `color` ile boyar; kenar ±0.5 px'de yumuşatılır.
    pub fn shade(&mut self, color: Rgba, sdf: impl Fn(f32, f32) -> f32) {
        for y in 0..self.h {
            for x in 0..self.w {
                let d = sdf(x as f32 + 0.5, y as f32 + 0.5);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let a = color.3 * cov;
                let p = &mut self.px[y * self.w + x];
                p[0] = color.0 * a + p[0] * (1.0 - a);
                p[1] = color.1 * a + p[1] * (1.0 - a);
                p[2] = color.2 * a + p[2] * (1.0 - a);
                p[3] = a + p[3] * (1.0 - a);
            }
        }
    }

    /// Kapsama maskesini (0..255, tuvalle aynı boyut) `color` ile karıştırır.
    pub fn mask(&mut self, mask: &[u8], color: Rgba) {
        for (p, &m) in self.px.iter_mut().zip(mask) {
            if m == 0 {
                continue;
            }
            let a = color.3 * m as f32 / 255.0;
            p[0] = color.0 * a + p[0] * (1.0 - a);
            p[1] = color.1 * a + p[1] * (1.0 - a);
            p[2] = color.2 * a + p[2] * (1.0 - a);
            p[3] = a + p[3] * (1.0 - a);
        }
    }

    /// Windows'un katmanlı pencereleri için premultiplied BGRA.
    pub fn to_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            out.push((p[2] * 255.0).round() as u8);
            out.push((p[1] * 255.0).round() as u8);
            out.push((p[0] * 255.0).round() as u8);
            out.push((p[3] * 255.0).round() as u8);
        }
        out
    }
}

/// Yuvarlatılmış dikdörtgen mesafe fonksiyonu.
pub fn sd_rrect(x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (x - cx).abs() - (hw - r);
    let qy = (y - cy).abs() - (hh - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Doğru parçasına uzaklık.
pub fn sd_seg(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (px, py) = (x - ax, y - ay);
    let (dx, dy) = (bx - ax, by - ay);
    let h = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    ((px - dx * h).powi(2) + (py - dy * h).powi(2)).sqrt()
}

/// Ekran kenarı parlaması: kenarlarda ince, köşelerde daha geniş ve parlak.
pub fn render_glow(w: usize, h: usize, scale: f32) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    let t = 26.0 * scale;
    let corner_len = 340.0 * scale;
    let band = ((t * 2.0).ceil() as usize).min(w / 2).min(h / 2).max(1);
    let (wf, hf) = (w as f32, h as f32);
    let mut put = |x: usize, y: usize| {
        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
        let ex = fx.min(wf - fx);
        let ey = fy.min(hf - fy);
        // En yakın kenara uzaklık: köşeler keskin (radius yok)
        let d = ex.min(ey);
        // köşeye yakınlık: kenar boyunca köşeden uzaklık
        let cf = (1.0 - ex.max(ey) / corner_len).max(0.0).powf(1.6);
        let te = t * (1.0 + cf);
        if d >= te {
            return;
        }
        let k = 1.0 - d / te;
        let mut a = k.powf(2.6) * (0.24 + 0.46 * cf);
        if d < 1.2 * scale {
            a += 0.18 * (0.5 + 0.5 * cf);
        }
        let a = a.clamp(0.0, 0.8);
        let i = (y * w + x) * 4;
        out[i] = (1.0 * a * 255.0) as u8; // B
        out[i + 1] = (0.62 * a * 255.0) as u8; // G
        out[i + 2] = (0.24 * a * 255.0) as u8; // R
        out[i + 3] = (a * 255.0) as u8;
    };
    for y in 0..h {
        if y < band || y >= h - band {
            for x in 0..w {
                put(x, y);
            }
        } else {
            for x in (0..band).chain(w - band..w) {
                put(x, y);
            }
        }
    }
    out
}

// ─────────────────────── katmanlı pencereler ──────────────────────

pub const LAYER_CLASS: windows::core::PCWSTR = w!("EkranOcrLayer");
const FADE_TIMER: usize = 1;

/// Premultiplied BGRA görüntüyü katmanlı pencereye basar (pencere kendi kopyasını
/// tutar; buradaki geçici bitmap hemen serbest bırakılır).
pub unsafe fn push_layered(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, bgra: &[u8], alpha: u8) {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else { return };
    if bits.is_null() {
        let _ = DeleteObject(dib);
        return;
    }
    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len().min((w * h * 4) as usize));
    let dc = CreateCompatibleDC(None);
    let old = SelectObject(dc, dib);
    let dst = POINT { x, y };
    let size = SIZE { cx: w, cy: h };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(hwnd, None, Some(&dst), Some(&size), dc, Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    let _ = DeleteObject(dib);
}

unsafe fn set_layer_alpha(hwnd: HWND, alpha: u8) {
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(hwnd, None, None, None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
}

/// Tıklamaları alttaki pencereye geçiren, odak çalmayan, ekran görüntüsüne girmeyen pencere.
pub unsafe fn create_layer_window(hinst: HINSTANCE, x: i32, y: i32, w: i32, h: i32) -> Option<HWND> {
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        LAYER_CLASS,
        w!(""),
        WS_POPUP,
        x,
        y,
        w.max(1),
        h.max(1),
        None,
        None,
        hinst,
        None,
    )
    .ok()?;
    let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    Some(hwnd)
}

pub unsafe fn raise(hwnd: HWND) {
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
}

pub unsafe extern "system" fn layer_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(-1), // HTTRANSPARENT
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER if wp.0 == FADE_TIMER => {
            // Yumuşak belirme
            let a = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) + 32).min(255);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, a);
            set_layer_alpha(hwnd, a as u8);
            if a >= 255 {
                let _ = KillTimer(hwnd, FADE_TIMER);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ───────────────────────── ekran parlaması ────────────────────────

thread_local! {
    static GLOWS: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn collect_monitor(hmon: HMONITOR, _: HDC, rc: *mut RECT, lp: LPARAM) -> BOOL {
    let list = &mut *(lp.0 as *mut Vec<(HMONITOR, RECT)>);
    list.push((hmon, *rc));
    TRUE
}

/// Her monitörün kenarlarına parlama çizer (zaten varsa en üste taşır).
pub unsafe fn glow_show(hinst: HINSTANCE) {
    let existing: Vec<isize> = GLOWS.with(|g| g.borrow().clone());
    if !existing.is_empty() {
        for h in existing {
            raise(HWND(h as *mut c_void));
        }
        return;
    }
    let mut mons: Vec<(HMONITOR, RECT)> = Vec::new();
    let _ = EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&mut mons as *mut _ as isize));
    let mut created = Vec::new();
    for (hmon, rc) in mons {
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let Some(hwnd) = create_layer_window(hinst, rc.left, rc.top, w, h) else { continue };
        let px = render_glow(w as usize, h as usize, dx as f32 / 96.0);
        push_layered(hwnd, rc.left, rc.top, w, h, &px, 0);
        drop(px);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        raise(hwnd);
        SetTimer(hwnd, FADE_TIMER, 15, None);
        created.push(hwnd.0 as isize);
    }
    GLOWS.with(|g| *g.borrow_mut() = created);
}

pub unsafe fn glow_hide() {
    let list: Vec<isize> = GLOWS.with(|g| std::mem::take(&mut *g.borrow_mut()));
    for h in list {
        let _ = DestroyWindow(HWND(h as *mut c_void));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glow_is_on_edges_only() {
        let (w, h) = (400, 300);
        let px = render_glow(w, h, 1.0);
        let a = |x: usize, y: usize| px[(y * w + x) * 4 + 3];
        assert!(a(0, 0) > 150); // köşe parlak
        assert!(a(200, 0) > 0); // kenar
        assert_eq!(a(200, 150), 0); // orta boş
        assert!(a(0, 0) > a(200, 0));
    }
}

#[cfg(test)]
mod preview {
    use super::*;
    fn write_bmp(path: &str, w: usize, h: usize, bgra: &[u8], bg: [u8; 3]) {
        let mut data = Vec::new();
        let row = w * 3;
        let pad = (4 - row % 4) % 4;
        for y in (0..h).rev() {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let a = bgra[i + 3] as u32;
                for c in 0..3 {
                    let v = bgra[i + c] as u32 + bg[c] as u32 * (255 - a) / 255;
                    data.push(v.min(255) as u8);
                }
            }
            data.extend(std::iter::repeat(0).take(pad));
        }
        let size = 54 + data.len();
        let mut f = Vec::new();
        f.extend(b"BM"); f.extend((size as u32).to_le_bytes()); f.extend([0u8; 4]); f.extend(54u32.to_le_bytes());
        f.extend(40u32.to_le_bytes()); f.extend((w as i32).to_le_bytes()); f.extend((h as i32).to_le_bytes());
        f.extend(1u16.to_le_bytes()); f.extend(24u16.to_le_bytes()); f.extend([0u8; 24]);
        f.extend(data);
        std::fs::write(path, f).unwrap();
    }
    #[test]
    fn preview_images() {
        let dir = std::env::var("PREVIEW_DIR").unwrap_or_default();
        if dir.is_empty() { return; }
        let g = render_glow(960, 540, 1.0);
        write_bmp(&format!("{dir}/glow.bmp"), 960, 540, &g, [30, 30, 30]);
    }
}
