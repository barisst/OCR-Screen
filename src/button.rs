//! Ekranın alt ortasındaki hap (pill) şeklindeki eylem butonu.
//!
//! - Alan seçilmeden önce: [ Tüm ekranı tara | ✕ ]
//! - OCR sürerken:         [ Taranıyor… ]
//! - Sonuç açıkken:        [ Tümünü kopyala | ✕ ]
//!   metin seçiliyse:      [ Tümünü kopyala | Seçileni kopyala | ✕ ]
//!   (kopyalama düğmeleri kopyalar ve arayüzü kapatır)
//!
//! ✕ = Esc. Seçim alanı veya metin kutuları butonun yerine denk gelirse buton
//! üst ortaya kayar. Pencere odak çalmaz (WS_EX_NOACTIVATE).

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::overlay::{push_layered, raise, sd_rrect, sd_seg, Canvas, Rgba, BG, BLUE, WHITE};

pub const BUTTON_CLASS: PCWSTR = w!("EkranOcrButton");
/// Butona tıklanınca bildirim penceresine gönderilen mesaj. wParam: PART_*.
pub const WM_APP_BUTTON: u32 = WM_APP + 4;
pub const PART_MAIN: usize = 0;
pub const PART_CLOSE: usize = 1;
pub const PART_SELECTED: usize = 2;
/// Bildirimlerin gideceği pencere (ana gizli pencere).
pub static NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);

const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BtnMode {
    Scan,
    Busy,
    Copy,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Main,
    Selected,
    Close,
}

impl Part {
    fn id(self) -> usize {
        match self {
            Part::Main => PART_MAIN,
            Part::Selected => PART_SELECTED,
            Part::Close => PART_CLOSE,
        }
    }
}

impl BtnMode {
    fn label(self) -> &'static str {
        match self {
            BtnMode::Scan => "Tüm ekranı tara",
            BtnMode::Busy => "Taranıyor…",
            BtnMode::Copy => "Tümünü kopyala",
        }
    }
}

struct Btn {
    hwnd: HWND,
    mode: BtnMode,
    has_sel: bool,
    hover: Option<Part>,
    pressed: Option<Part>,
    tracking: bool,
    mon: RECT,
    work: RECT,
    scale: f32,
    slot: usize,
}

thread_local! {
    static BTN: RefCell<Option<Btn>> = const { RefCell::new(None) };
}

fn with_btn<R>(f: impl FnOnce(&mut Btn) -> R) -> Option<R> {
    BTN.with(|b| b.borrow_mut().as_mut().map(f))
}

// ───────────────────────────── düzen ─────────────────────────────

/// Butonun bölümleri: (bölüm, sol x, sağ x). `None` bölüm = tıklanamaz.
pub fn segments(mode: BtnMode, has_sel: bool, scale: f32) -> Vec<(Option<Part>, f32, f32)> {
    let r = |v: f32| (v * scale).round();
    match mode {
        BtnMode::Busy => vec![(None, 0.0, r(250.0))],
        BtnMode::Scan => vec![(Some(Part::Main), 0.0, r(208.0)), (Some(Part::Close), r(208.0), r(250.0))],
        BtnMode::Copy if !has_sel => {
            vec![(Some(Part::Main), 0.0, r(208.0)), (Some(Part::Close), r(208.0), r(250.0))]
        }
        BtnMode::Copy => vec![
            (Some(Part::Main), 0.0, r(196.0)),
            (Some(Part::Selected), r(196.0), r(374.0)),
            (Some(Part::Close), r(374.0), r(416.0)),
        ],
    }
}

pub fn button_size(mode: BtnMode, has_sel: bool, scale: f32) -> (i32, i32) {
    let w = segments(mode, has_sel, scale).last().map(|s| s.2).unwrap_or(0.0);
    (w as i32, (40.0 * scale).round() as i32)
}

/// Butonun içindeki x konumuna göre hangi bölüm.
pub fn part_at(mode: BtnMode, has_sel: bool, x: i32, scale: f32) -> Option<Part> {
    let xf = x as f32;
    segments(mode, has_sel, scale)
        .into_iter()
        .find(|&(_, a, b)| xf >= a && xf < b)
        .and_then(|s| s.0)
}

/// Yuva 0 = alt orta, 1 = üst orta.
pub fn slot_pos(work: RECT, size: (i32, i32), scale: f32, slot: usize) -> POINT {
    let (bw, bh) = size;
    let margin = (28.0 * scale) as i32;
    let x = work.left + (work.right - work.left - bw) / 2;
    let y = if slot == 0 { work.bottom - bh - margin } else { work.top + margin };
    POINT { x, y }
}

/// Yuvanın kapladığı alan (biraz paylı).
fn slot_rect(work: RECT, size: (i32, i32), scale: f32, slot: usize) -> RECT {
    let pad = (8.0 * scale) as i32;
    let p = slot_pos(work, size, scale, slot);
    RECT { left: p.x - pad, top: p.y - pad, right: p.x + size.0 + pad, bottom: p.y + size.1 + pad }
}

fn intersects(a: &RECT, b: &RECT) -> bool {
    !(a.right <= b.left || a.left >= b.right || a.bottom <= b.top || a.top >= b.bottom)
}

/// Engellerle en az çakışan yuvayı seçer (eşitlikte alt orta).
pub fn choose_slot(work: RECT, size: (i32, i32), scale: f32, avoid: &[RECT]) -> usize {
    let hits = |slot: usize| {
        let r = slot_rect(work, size, scale, slot);
        avoid.iter().filter(|o| intersects(&r, o)).count()
    };
    if hits(1) < hits(0) {
        1
    } else {
        0
    }
}

/// İmlecin üstündeki kutu mevcut yuvaya denk geliyorsa diğer yuvaya geç;
/// denk gelmiyorsa (veya diğer yuva da doluysa) yerinde kal.
pub fn dodge_slot(work: RECT, size: (i32, i32), scale: f32, cur: usize, r: RECT) -> usize {
    let other = 1 - cur;
    if intersects(&slot_rect(work, size, scale, cur), &r)
        && !intersects(&slot_rect(work, size, scale, other), &r)
    {
        other
    } else {
        cur
    }
}

// ───────────────────────────── çizim ─────────────────────────────

unsafe fn make_font(px: i32) -> HFONT {
    let mut lf = LOGFONTW {
        lfHeight: -px.max(6),
        lfWeight: 400,
        lfCharSet: DEFAULT_CHARSET,
        lfQuality: ANTIALIASED_QUALITY,
        ..Default::default()
    };
    for (i, c) in "Segoe UI".encode_utf16().enumerate() {
        lf.lfFaceName[i] = c;
    }
    CreateFontIndirectW(&lf)
}

/// Metni gri tonlu bir kapsama maskesine çizer (katmanlı pencerede alfa bozulmasın diye).
unsafe fn text_mask(text: &str, px: i32, w: usize, h: usize, x: i32, y: i32) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else { return out };
    if bits.is_null() {
        let _ = DeleteObject(dib);
        return out;
    }
    let dc = CreateCompatibleDC(None);
    let old = SelectObject(dc, dib);
    let font = make_font(px);
    let old_font = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(0x00FFFFFF));
    let wide: Vec<u16> = text.encode_utf16().collect();
    let _ = TextOutW(dc, x, y, &wide);
    let _ = GdiFlush();
    let src = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
    for (o, p) in out.iter_mut().zip(src.chunks_exact(4)) {
        *o = p[0].max(p[1]).max(p[2]);
    }
    SelectObject(dc, old_font);
    let _ = DeleteObject(font);
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    let _ = DeleteObject(dib);
    out
}

unsafe fn text_size(text: &str, px: i32) -> SIZE {
    let dc = CreateCompatibleDC(None);
    let font = make_font(px);
    let old = SelectObject(dc, font);
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
    SelectObject(dc, old);
    let _ = DeleteObject(font);
    let _ = DeleteDC(dc);
    size
}

#[derive(Clone, Copy)]
enum Icon {
    Scan,
    Copy,
    Selected,
    Busy,
}

/// İkonu (16×16 mantıksal kutu) `ix` solundan, dikeyde `cy` ortalı çizer.
fn draw_icon(c: &mut Canvas, icon: Icon, ix: f32, cy: f32, s: f32, bgc: Rgba) {
    let f = |v: f32| v * s;
    let st = f(0.85);
    match icon {
        Icon::Scan => {
            let (l, r, t, b) = (ix + f(1.0), ix + f(15.0), cy - f(7.0), cy + f(7.0));
            let k = f(4.5);
            for (ax, ay, bx, by) in [
                (l, t, l + k, t), (l, t, l, t + k),
                (r, t, r - k, t), (r, t, r, t + k),
                (l, b, l + k, b), (l, b, l, b - k),
                (r, b, r - k, b), (r, b, r, b - k),
            ] {
                c.shade(WHITE, |x, y| sd_seg(x, y, ax, ay, bx, by) - st);
            }
            c.shade(BLUE, |x, y| sd_seg(x, y, l + f(3.0), cy, r - f(3.0), cy) - st);
        }
        Icon::Copy => {
            let back = |x: f32, y: f32| sd_rrect(x, y, ix + f(6.0), cy - f(2.2), f(4.5), f(5.5), f(1.6));
            let front = |x: f32, y: f32| sd_rrect(x, y, ix + f(10.0), cy + f(2.2), f(4.5), f(5.5), f(1.6));
            c.shade(Rgba(WHITE.0, WHITE.1, WHITE.2, 0.55), |x, y| back(x, y).abs() - st);
            c.shade(Rgba(bgc.0, bgc.1, bgc.2, 1.0), front);
            c.shade(WHITE, |x, y| front(x, y).abs() - st);
        }
        Icon::Selected => {
            // Mavi seçim vurgusu + metin imleci (I)
            c.shade(Rgba(BLUE.0, BLUE.1, BLUE.2, 0.85), |x, y| {
                sd_rrect(x, y, ix + f(6.5), cy, f(6.0), f(4.5), f(1.2))
            });
            let bx = ix + f(14.0);
            c.shade(WHITE, |x, y| sd_seg(x, y, bx, cy - f(6.5), bx, cy + f(6.5)) - st);
            c.shade(WHITE, |x, y| sd_seg(x, y, bx - f(2.2), cy - f(6.5), bx + f(2.2), cy - f(6.5)) - st);
            c.shade(WHITE, |x, y| sd_seg(x, y, bx - f(2.2), cy + f(6.5), bx + f(2.2), cy + f(6.5)) - st);
        }
        Icon::Busy => {
            for (i, a) in [0.95f32, 0.6, 0.3].iter().enumerate() {
                let dx = ix + f(2.5) + f(5.5) * i as f32;
                c.shade(Rgba(BLUE.0, BLUE.1, BLUE.2, *a), |x, y| {
                    ((x - dx).powi(2) + (y - cy).powi(2)).sqrt() - f(1.8)
                });
            }
        }
    }
}

/// Buton görüntüsü (premultiplied BGRA, genişlik, yükseklik).
pub unsafe fn render_button(
    mode: BtnMode,
    has_sel: bool,
    hover: Option<Part>,
    pressed: Option<Part>,
    scale: f32,
) -> (Vec<u8>, i32, i32) {
    let s = scale.max(0.5);
    let (bw, bh) = button_size(mode, has_sel, s);
    let (wf, hf) = (bw as f32, bh as f32);
    let mut c = Canvas::new(bw as usize, bh as usize);
    let f = |v: f32| v * s;
    let segs = segments(mode, has_sel, s);

    // Tam yuvarlak hap gövdesi
    let body = |x: f32, y: f32| sd_rrect(x, y, wf / 2.0, hf / 2.0, wf / 2.0 - 0.5, hf / 2.0 - 0.5, hf / 2.0 - 0.5);
    c.shade(BG, body);

    // Bölüm vurguları (gövdeye ve bölüme kırpılmış)
    let mut seg_bg = Vec::with_capacity(segs.len());
    for &(part, a, b) in &segs {
        let hl = part.and_then(|p| {
            let close = p == Part::Close;
            if pressed == Some(p) {
                Some(if close { Rgba(0.55, 0.12, 0.14, 0.97) } else { Rgba(0.08, 0.25, 0.48, 0.97) })
            } else if hover == Some(p) {
                Some(if close { Rgba(0.75, 0.18, 0.2, 0.95) } else { Rgba(0.12, 0.36, 0.66, 0.96) })
            } else {
                None
            }
        });
        if let Some(col) = hl {
            c.shade(col, |x, y| body(x, y).max(a - x).max(x - b));
        }
        seg_bg.push(hl.unwrap_or(BG));
    }
    c.shade(Rgba(BLUE.0, BLUE.1, BLUE.2, 0.85), |x, y| body(x, y).abs() - f(0.6));

    // İnce ayırıcılar
    for &(_, a, _) in segs.iter().skip(1) {
        c.shade(Rgba(1.0, 1.0, 1.0, 0.22), |x, y| sd_seg(x, y, a, f(10.0), a, hf - f(10.0)) - f(0.5));
    }

    let st = f(0.85);
    let px = (13.0 * s).round() as i32;
    let cy = hf / 2.0;
    let last = segs.len() - 1;
    let mut mask = vec![0u8; (bw * bh) as usize];

    for (i, &(part, a, b)) in segs.iter().enumerate() {
        if part == Some(Part::Close) {
            let (cx, k) = (a + (b - a) / 2.0 - f(2.0), f(4.5));
            c.shade(WHITE, |x, y| sd_seg(x, y, cx - k, cy - k, cx + k, cy + k) - st);
            c.shade(WHITE, |x, y| sd_seg(x, y, cx - k, cy + k, cx + k, cy - k) - st);
            continue;
        }
        let (label, icon) = match (mode, part) {
            (BtnMode::Busy, _) => (mode.label(), Icon::Busy),
            (BtnMode::Scan, _) => (mode.label(), Icon::Scan),
            (BtnMode::Copy, Some(Part::Selected)) => ("Seçileni kopyala", Icon::Selected),
            (BtnMode::Copy, _) => (mode.label(), Icon::Copy),
        };
        let ts = text_size(label, px);
        let (icon_w, gap) = (f(16.0), f(8.0));
        let total = icon_w + gap + ts.cx as f32;
        // Yuvarlak uçlarda içeriği biraz içeri al
        let nudge = if i == 0 && last > 0 { f(6.0) } else if i == last && i > 0 { -f(6.0) } else { 0.0 };
        let ix = (a + (b - a - total) / 2.0 + nudge).round();
        draw_icon(&mut c, icon, ix, cy, s, seg_bg[i]);
        let tx = (ix + icon_w + gap).round() as i32;
        let ty = ((hf - ts.cy as f32) / 2.0).round() as i32;
        let m = text_mask(label, px, bw as usize, bh as usize, tx, ty);
        for (o, v) in mask.iter_mut().zip(m) {
            *o = (*o).max(v);
        }
    }
    let text_color = if mode == BtnMode::Busy { Rgba(0.8, 0.8, 0.85, 0.85) } else { WHITE };
    c.mask(&mask, text_color);
    (c.to_bgra(), bw, bh)
}

// ───────────────────────────── pencere ────────────────────────────

/// Mevcut duruma göre çizip konumlandırır. BTN ödünç alınmışken pencere
/// fonksiyonu çağrılmaz (mesajlar iç içe gelebilir).
unsafe fn redraw() {
    let Some((hwnd, pos, mode, has_sel, hover, pressed, scale)) = with_btn(|b| {
        let size = button_size(b.mode, b.has_sel, b.scale);
        (b.hwnd, slot_pos(b.work, size, b.scale, b.slot), b.mode, b.has_sel, b.hover, b.pressed, b.scale)
    }) else {
        return;
    };
    let (px, w, h) = render_button(mode, has_sel, hover, pressed, scale);
    push_layered(hwnd, pos.x, pos.y, w, h, &px, 255);
}

/// Butonu gösterir / günceller. `mon` verilirse o monitöre taşınır.
pub unsafe fn button_show(hinst: HINSTANCE, mon: Option<HMONITOR>, mode: BtnMode, avoid: Vec<RECT>) {
    let exists = with_btn(|_| ()).is_some();
    if !exists {
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            BUTTON_CLASS,
            w!("Ekran OCR"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            hinst,
            None,
        ) else {
            return;
        };
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        BTN.with(|b| {
            *b.borrow_mut() = Some(Btn {
                hwnd,
                mode,
                has_sel: false,
                hover: None,
                pressed: None,
                tracking: false,
                mon: RECT::default(),
                work: RECT::default(),
                scale: 1.0,
                slot: 0,
            })
        });
    }
    let monitor_info = mon.map(|m| {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, mi.rcWork, dx as f32 / 96.0)
    });
    let hwnd = with_btn(|b| {
        if let Some((m, wk, sc)) = monitor_info {
            b.mon = m;
            b.work = wk;
            b.scale = sc;
        }
        b.mode = mode;
        b.has_sel = false;
        let size = button_size(b.mode, b.has_sel, b.scale);
        b.slot = choose_slot(b.work, size, b.scale, &avoid);
        b.hwnd
    });
    redraw();
    if let Some(h) = hwnd {
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        raise(h);
    }
}

pub unsafe fn button_set_mode(mode: BtnMode) {
    if with_btn(|b| b.mode = mode).is_some() {
        redraw();
    }
}

/// Sonuç penceresinde metin seçili mi? Değiştiyse "Seçileni kopyala" bölümü eklenir/kalkar.
pub unsafe fn button_set_selection(has_sel: bool) {
    let changed = with_btn(|b| {
        let changed = b.mode == BtnMode::Copy && b.has_sel != has_sel;
        if changed {
            b.has_sel = has_sel;
            if b.hover == Some(Part::Selected) {
                b.hover = None;
            }
        }
        changed
    });
    if changed == Some(true) {
        redraw();
    }
}

/// Engeller değişti (ör. seçim dikdörtgeni büyüdü): gerekirse diğer yuvaya kay.
pub unsafe fn button_avoid(avoid: Vec<RECT>) {
    let moved = with_btn(|b| {
        let size = button_size(b.mode, b.has_sel, b.scale);
        let slot = choose_slot(b.work, size, b.scale, &avoid);
        let moved = slot != b.slot;
        b.slot = slot;
        moved
    });
    if moved == Some(true) {
        redraw();
    }
}

/// Fare altındaki metin kutusu butonun altında kalıyorsa butonu kaçır.
pub unsafe fn button_dodge(r: RECT) {
    let moved = with_btn(|b| {
        let size = button_size(b.mode, b.has_sel, b.scale);
        let slot = dodge_slot(b.work, size, b.scale, b.slot, r);
        let moved = slot != b.slot;
        b.slot = slot;
        moved
    });
    if moved == Some(true) {
        redraw();
    }
}

pub unsafe fn button_raise() {
    if let Some(h) = with_btn(|b| b.hwnd) {
        raise(h);
    }
}

pub unsafe fn button_hide() {
    let b = BTN.with(|b| b.borrow_mut().take());
    if let Some(b) = b {
        let _ = DestroyWindow(b.hwnd);
    }
}

/// Butonun bulunduğu monitörün tam alanı (ekran koordinatı).
pub fn button_monitor() -> Option<RECT> {
    with_btn(|b| b.mon)
}

fn lp_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32)
}

pub unsafe extern "system" fn button_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let hand = with_btn(|b| b.hover.is_some()).unwrap_or(false);
            if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                SetCursor(c);
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let need_track = with_btn(|b| !b.tracking).unwrap_or(false);
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let ok = TrackMouseEvent(&mut tme).is_ok();
                with_btn(|b| b.tracking = ok);
            }
            let (x, _) = lp_xy(lp);
            let changed = with_btn(|b| {
                let part = part_at(b.mode, b.has_sel, x, b.scale);
                std::mem::replace(&mut b.hover, part) != part
            });
            if changed == Some(true) {
                redraw();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_btn(|b| {
                b.tracking = false;
                b.hover = None;
                b.pressed = None;
            });
            redraw();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, _) = lp_xy(lp);
            with_btn(|b| b.pressed = part_at(b.mode, b.has_sel, x, b.scale));
            SetCapture(hwnd);
            redraw();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lp_xy(lp);
            let (pressed, now) = with_btn(|b| {
                let now = part_at(b.mode, b.has_sel, x, b.scale);
                (b.pressed.take(), now)
            })
            .unwrap_or((None, None));
            let _ = ReleaseCapture();
            redraw();
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let inside = y >= 0 && y < rc.bottom;
            if let (Some(p), true) = (pressed, inside) {
                if Some(p) == now {
                    let n = HWND(NOTIFY_HWND.load(Ordering::Relaxed) as *mut c_void);
                    let _ = PostMessageW(n, WM_APP_BUTTON, WPARAM(p.id()), LPARAM(0));
                }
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
    fn slots_avoid_obstacles() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        let size = button_size(BtnMode::Copy, false, 1.0);
        assert_eq!(choose_slot(work, size, 1.0, &[]), 0);
        let bottom = slot_pos(work, size, 1.0, 0);
        assert_eq!(bottom.x, (1920 - size.0) / 2);
        assert_eq!(bottom.y, 1040 - size.1 - 28);
        // seçim alt ortaya denk geliyor → üst orta
        let sel = RECT { left: 700, top: 900, right: 1200, bottom: 1000 };
        assert_eq!(choose_slot(work, size, 1.0, &[sel]), 1);
        // iki yuvada da engel: daha az çakışan seçilir
        let top = RECT { left: 800, top: 20, right: 900, bottom: 60 };
        let b2 = RECT { left: 820, top: 960, right: 860, bottom: 990 };
        assert_eq!(choose_slot(work, size, 1.0, &[sel, b2, top]), 1);
        assert_eq!(choose_slot(work, size, 1.0, &[sel, top]), 0);
    }

    #[test]
    fn dodges_only_when_box_is_under_button() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        let size = button_size(BtnMode::Copy, false, 1.0);
        let under = RECT { left: 900, top: 975, right: 1100, bottom: 995 };
        assert_eq!(dodge_slot(work, size, 1.0, 0, under), 1);
        let elsewhere = RECT { left: 100, top: 500, right: 400, bottom: 520 };
        assert_eq!(dodge_slot(work, size, 1.0, 0, elsewhere), 0);
        assert_eq!(dodge_slot(work, size, 1.0, 1, elsewhere), 1);
        let top_box = RECT { left: 900, top: 35, right: 1100, bottom: 55 };
        assert_eq!(dodge_slot(work, size, 1.0, 1, top_box), 0);
    }

    #[test]
    fn parts() {
        let (bw, _) = button_size(BtnMode::Scan, false, 1.0);
        assert_eq!(part_at(BtnMode::Scan, false, 10, 1.0), Some(Part::Main));
        assert_eq!(part_at(BtnMode::Scan, false, bw - 5, 1.0), Some(Part::Close));
        assert_eq!(part_at(BtnMode::Copy, false, bw - 5, 1.0), Some(Part::Close));
        assert_eq!(part_at(BtnMode::Busy, false, 10, 1.0), None);
        assert_eq!(part_at(BtnMode::Busy, false, bw - 5, 1.0), None);
        assert_eq!(part_at(BtnMode::Scan, false, bw + 1, 1.0), None);
        // seçim varken üç bölüm
        let (sw, _) = button_size(BtnMode::Copy, true, 1.0);
        assert!(sw > bw);
        assert_eq!(part_at(BtnMode::Copy, true, 10, 1.0), Some(Part::Main));
        assert_eq!(part_at(BtnMode::Copy, true, 250, 1.0), Some(Part::Selected));
        assert_eq!(part_at(BtnMode::Copy, true, sw - 5, 1.0), Some(Part::Close));
        // tarama modunda seçim bayrağı etkisiz
        assert_eq!(button_size(BtnMode::Scan, true, 1.0).0, bw);
    }

    #[test]
    fn renders_all_modes() {
        for (m, sel) in [(BtnMode::Scan, false), (BtnMode::Busy, false), (BtnMode::Copy, false), (BtnMode::Copy, true)] {
            let (ew, eh) = button_size(m, sel, 1.0);
            let (px, w, h) = unsafe { render_button(m, sel, None, None, 1.0) };
            assert_eq!((w, h), (ew, eh));
            assert_eq!(px.len(), (w * h * 4) as usize);
            assert!(px.chunks_exact(4).any(|p| p[0] > 200 && p[3] > 200), "{m:?}");
            // tam yuvarlak: köşe pikseli şeffaf
            assert_eq!(px[3], 0);
        }
    }
}

#[cfg(test)]
mod preview {
    use super::*;
    #[test]
    fn preview_buttons() {
        let dir = std::env::var("PREVIEW_DIR").unwrap_or_default();
        if dir.is_empty() {
            return;
        }
        let cases = [
            ("1_scan", BtnMode::Scan, false, None),
            ("2_copy", BtnMode::Copy, false, None),
            ("3_copy_sel", BtnMode::Copy, true, None),
            ("4_copy_sel_hover", BtnMode::Copy, true, Some(Part::Selected)),
            ("5_copy_sel_hover_x", BtnMode::Copy, true, Some(Part::Close)),
        ];
        for (name, m, sel, hv) in cases {
            let (px, w, h) = unsafe { render_button(m, sel, hv, None, 2.0) };
            std::fs::write(format!("{dir}/btn_{name}_{w}x{h}.bgra"), px).unwrap();
        }
    }
}
