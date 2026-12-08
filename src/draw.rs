// Drawing for the window: GDI into a 32-bit bitmap in memory, text with DrawTextW. No crates.
// Canvas, fonts, colours, theme, icon and BMP; plus the icon font Segoe Fluent Icons.
use crate::ffi::*;
use std::ffi::c_void;
use std::ptr::null_mut;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Bounds {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.w > 0 && self.h > 0 && x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}
/// 32-bit memory bitmap (pixels 0x00RRGGBB, top down) with a drawing context.
pub struct Canvas {
    pub dc: HDC,
    pub bmp: HBITMAP,
    old_one: HGDIOBJ,
    pub bits: *mut u32,
    pub w: i32,
    pub h: i32,
    /// Drawing happens only inside this rectangle (redraw of a changed part of the window); by default the whole canvas.
    clip: std::cell::Cell<Bounds>,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..Default::default() },
                bmiColors: [0],
            };
            let dc = CreateCompatibleDC(0);
            if dc == 0 {
                return None;
            }
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, 0, 0);
            if bmp == 0 || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old_one = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT);
            Some(Canvas { dc, bmp, old_one, bits: bits as *mut u32, w, h, clip: std::cell::Cell::new(Bounds { x: 0, y: 0, w, h }) })
        }
    }

    /// Read-only pixels.
    pub fn pixels(&self) -> &[u32] {
        unsafe { GdiFlush() };
        unsafe { std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize) }
    }

    /// Writable pixels (exclusive access through &mut).
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { GdiFlush() };
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    /// Mutable pixels for drawing methods taking &self.
    /// SAFETY: only a canvas method calls it; it holds the single slice for the whole drawing and calls no other
    /// canvas method or GDI on this DC meanwhile; the canvas is not Sync (raw pointer), so no other thread can hold a slice.
    #[allow(clippy::mut_from_ref)]
    unsafe fn px(&self) -> &mut [u32] {
        GdiFlush();
        std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize)
    }

    /// Limits drawing to a rectangle (pixels and GDI text); `None` = the whole canvas.
    pub fn set_clip(&self, r: Option<Bounds>) {
        let whole = Bounds { x: 0, y: 0, w: self.w, h: self.h };
        let k = r.map(|r| {
            let x0 = r.x.max(0);
            let y0 = r.y.max(0);
            let x1 = (r.x + r.w).min(self.w);
            let y1 = (r.y + r.h).min(self.h);
            Bounds { x: x0, y: y0, w: (x1 - x0).max(0), h: (y1 - y0).max(0) }
        });
        let k = k.unwrap_or(whole);
        self.clip.set(k);
        unsafe {
            SelectClipRgn(self.dc, 0);
            if k != whole {
                IntersectClipRect(self.dc, k.x, k.y, k.x + k.w, k.y + k.h);
            }
        }
    }

    /// Does the rectangle touch the drawing area?
    pub fn visible(&self, r: Bounds) -> bool {
        let k = self.clip.get();
        r.x < k.x + k.w && r.x + r.w > k.x && r.y < k.y + k.h && r.y + r.h > k.y
    }

    /// Copies rectangle `r` from another canvas of the same size to the same place.
    pub fn copy_from(&self, z: &Canvas, r: Bounds) {
        unsafe { BitBlt(self.dc, r.x, r.y, r.w, r.h, z.dc, r.x, r.y, SRCCOPY) };
    }

    /// Fills a rectangle with a colour (cropped to the canvas).
    pub fn fill(&self, r: Bounds, c: u32) {
        let (x0, y0, x1, y1) = self.crop(r);
        if x0 >= x1 {
            return;
        }
        let px = unsafe { self.px() };
        for y in y0..y1 {
            px[(y * self.w + x0) as usize..(y * self.w + x1) as usize].fill(c);
        }
    }

    fn crop(&self, r: Bounds) -> (i32, i32, i32, i32) {
        let k = self.clip.get();
        let x0 = r.x.max(k.x);
        let y0 = r.y.max(k.y);
        let x1 = (r.x + r.w).min(k.x + k.w);
        let y1 = (r.y + r.h).min(k.y + k.h);
        if x1 <= x0 || y1 <= y0 {
            (0, 0, 0, 0)
        } else {
            (x0, y0, x1, y1)
        }
    }

    /// Map tile: vertical gradient (lighter at the top, darker at the bottom) and a darker right and bottom edge.
    pub fn tile(&self, r: Bounds, c: u32, mute: f32) {
        let (x0, y0, x1, y1) = self.crop(r);
        if x0 >= x1 {
            return;
        }
        let px = unsafe { self.px() };
        let h = r.h.max(1) as f32;
        let border = mix(darker(c, 0.22), BACKGROUND_DIM, mute);
        let edge_x = r.x + r.w - 1;
        let edge_y = r.y + r.h - 1;
        for y in y0..y1 {
            let t = (y - r.y) as f32 / h;
            let row = mix(if t < 0.5 { lighter(c, 0.08 * (1.0 - 2.0 * t)) } else { darker(c, 0.10 * (2.0 * t - 1.0)) }, BACKGROUND_DIM, mute);
            let z = (y * self.w) as usize;
            if y == edge_y && r.h > 2 {
                px[z + x0 as usize..z + x1 as usize].fill(border);
            } else {
                px[z + x0 as usize..z + x1 as usize].fill(row);
                if edge_x < x1 && r.w > 2 {
                    px[z + edge_x as usize] = border;
                }
            }
        }
    }

    /// Dims a rectangle towards a colour (k = 0 nothing, 1 fully).
    pub fn dim(&self, r: Bounds, c: u32, k: f32) {
        let (x0, y0, x1, y1) = self.crop(r);
        let px = unsafe { self.px() };
        for y in y0..y1 {
            for x in x0..x1 {
                let i = (y * self.w + x) as usize;
                px[i] = mix(px[i], c, k);
            }
        }
    }

    /// Outline of thickness t inside the rectangle.
    pub fn outline(&self, r: Bounds, t: i32, c: u32) {
        let t = t.min(r.w / 2).min(r.h / 2).max(1);
        self.fill(Bounds { x: r.x, y: r.y, w: r.w, h: t }, c);
        self.fill(Bounds { x: r.x, y: r.y + r.h - t, w: r.w, h: t }, c);
        self.fill(Bounds { x: r.x, y: r.y, w: t, h: r.h }, c);
        self.fill(Bounds { x: r.x + r.w - t, y: r.y, w: t, h: r.h }, c);
    }

    /// Anti-aliased rounded rectangle (fill).
    pub fn shape(&self, r: Bounds, radius: f32, c: u32) {
        let (x0, y0, x1, y1) = self.crop(r);
        let px = unsafe { self.px() };
        let (l, t, rr, b) = (r.x as f32, r.y as f32, (r.x + r.w) as f32, (r.y + r.h) as f32);
        for y in y0..y1 {
            for x in x0..x1 {
                let a = coverage(x as f32 + 0.5, y as f32 + 0.5, l, t, rr, b, radius);
                if a > 0.0 {
                    let i = (y * self.w + x) as usize;
                    px[i] = mix(px[i], c, a);
                }
            }
        }
    }

    /// Anti-aliased rounded outline of thickness t.
    pub fn shape_outline(&self, r: Bounds, radius: f32, t: f32, c: u32) {
        let (x0, y0, x1, y1) = self.crop(r);
        let px = unsafe { self.px() };
        let (l, tp, rr, b) = (r.x as f32, r.y as f32, (r.x + r.w) as f32, (r.y + r.h) as f32);
        for y in y0..y1 {
            for x in x0..x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let von = coverage(fx, fy, l, tp, rr, b, radius);
                let inner = coverage(fx, fy, l + t, tp + t, rr - t, b - t, (radius - t).max(0.0));
                let a = (von - inner).max(0.0);
                if a > 0.0 {
                    let i = (y * self.w + x) as usize;
                    px[i] = mix(px[i], c, a);
                }
            }
        }
    }

    /// Anti-aliased triangle (expand arrow in a list): coverage from 4 x 4 samples per pixel.
    pub fn triangle(&self, a: (f32, f32), b: (f32, f32), c: (f32, f32), color: u32) {
        let k = self.clip.get();
        let x0 = (a.0.min(b.0).min(c.0).floor() as i32).max(k.x);
        let x1 = (a.0.max(b.0).max(c.0).ceil() as i32).min(k.x + k.w);
        let y0 = (a.1.min(b.1).min(c.1).floor() as i32).max(k.y);
        let y1 = (a.1.max(b.1).max(c.1).ceil() as i32).min(k.y + k.h);
        let edge = |p: (f32, f32), q: (f32, f32), x: f32, y: f32| (q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0);
        let signed_area = edge(a, b, c.0, c.1);
        if signed_area.abs() < 1e-3 {
            return;
        }
        let px = unsafe { self.px() };
        for y in y0..y1 {
            for x in x0..x1 {
                let mut n = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let (fx, fy) = (x as f32 + (sx as f32 + 0.5) / 4.0, y as f32 + (sy as f32 + 0.5) / 4.0);
                        let (w0, w1, w2) = (edge(b, c, fx, fy), edge(c, a, fx, fy), edge(a, b, fx, fy));
                        if (w0 * signed_area >= 0.0) && (w1 * signed_area >= 0.0) && (w2 * signed_area >= 0.0) {
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    let i = (y * self.w + x) as usize;
                    px[i] = mix(px[i], color, n as f32 / 16.0);
                }
            }
        }
    }

    pub fn circle(&self, cx: i32, cy: i32, radius: f32, c: u32) {
        let p = radius.ceil() as i32 + 1;
        self.shape(Bounds { x: cx - p, y: cy - p, w: 2 * p, h: 2 * p }, radius, c);
    }

    /// Image w x h (pixels 0xAARRGGBB with premultiplied alpha) at (x, y) with rounded corners;
    /// transparent parts show the colour `under`. At most `max_w` px wide (narrow window), cropped to the canvas.
    #[allow(clippy::too_many_arguments)]
    pub fn image(&self, x: i32, y: i32, w: i32, h: i32, max_w: i32, source: &[u32], radius: f32, under: u32) {
        if w <= 0 || h <= 0 || source.len() < (w * h) as usize {
            return;
        }
        let stride = w;
        let w = w.min(max_w);
        if w <= 0 {
            return;
        }
        let (x0, y0, x1, y1) = self.crop(Bounds { x, y, w, h });
        if x0 >= x1 {
            return;
        }
        let px = unsafe { self.px() };
        let (l, t, rr, b) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
        let (pr, pg, pb) = ((under >> 16) & 255, (under >> 8) & 255, under & 255);
        for yy in y0..y1 {
            let corner_y = (yy - y) as f32 + 0.5 < radius || (y + h - yy) as f32 - 0.5 < radius;
            for xx in x0..x1 {
                let s = source[((yy - y) * stride + (xx - x)) as usize];
                let a = s >> 24;
                let c = if a == 255 {
                    s & 0xFF_FF_FF
                } else {
                    let k = 255 - a;
                    let chan = |sc: u32, pc: u32| (sc + (pc * k + 127) / 255).min(255);
                    (chan((s >> 16) & 255, pr) << 16) | (chan((s >> 8) & 255, pg) << 8) | chan(s & 255, pb)
                };
                let i = (yy * self.w + xx) as usize;
                let corner = corner_y && ((xx - x) as f32 + 0.5 < radius || (x + w - xx) as f32 - 0.5 < radius);
                if !corner {
                    px[i] = c;
                } else {
                    let k = coverage(xx as f32 + 0.5, yy as f32 + 0.5, l, t, rr, b, radius);
                    if k > 0.0 {
                        px[i] = mix(px[i], c, k);
                    }
                }
            }
        }
    }

    /// Copies part of another canvas to (x, y).
    pub fn push(&self, z: &Canvas, x: i32, y: i32) {
        unsafe { BitBlt(self.dc, x, y, z.w, z.h, z.dc, 0, 0, SRCCOPY) };
    }

    /// Text in a rectangle (no height measuring, DT_CALCRECT would draw the text twice). `flags` are DT_*.
    /// Text outside the drawing area is skipped; the DC's original font is restored after drawing (otherwise DeleteObject
    /// of a font selected into the DC would fail and the font would stay in memory).
    pub fn text(&self, font: &Font, c: u32, text: &str, r: Bounds, flags: u32) {
        if r.w <= 0 || text.is_empty() || !self.visible(Bounds { x: r.x - r.h, y: r.y - r.h, w: r.w + 2 * r.h, h: 3 * r.h.max(1) }) {
            return;
        }
        unsafe {
            let old_values = SelectObject(self.dc, font.0);
            SetTextColor(self.dc, cref(c));
            let t: Vec<u16> = text.encode_utf16().collect();
            let mut rc = RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h.max(1) };
            DrawTextW(self.dc, t.as_ptr(), t.len() as i32, &mut rc, flags | DT_NOPREFIX);
            SelectObject(self.dc, old_values);
        }
    }

    pub fn width(&self, font: &Font, text: &str) -> i32 {
        unsafe {
            let old_values = SelectObject(self.dc, font.0);
            let t: Vec<u16> = text.encode_utf16().collect();
            let mut s = SIZE::default();
            GetTextExtentPoint32W(self.dc, t.as_ptr(), t.len() as i32, &mut s);
            SelectObject(self.dc, old_values);
            s.cx
        }
    }

    pub fn height(&self, font: &Font) -> i32 {
        unsafe {
            let old_values = SelectObject(self.dc, font.0);
            let t: Vec<u16> = "\u{C1}g".encode_utf16().collect();
            let mut s = SIZE::default();
            GetTextExtentPoint32W(self.dc, t.as_ptr(), t.len() as i32, &mut s);
            SelectObject(self.dc, old_values);
            s.cy.max(1)
        }
    }

    /// Pixels as BGRA with full alpha (for saving).
    pub fn snapshot(&self) -> Vec<u32> {
        self.pixels().iter().map(|c| c | 0xFF00_0000).collect()
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old_one);
            DeleteDC(self.dc);
            DeleteObject(self.bmp);
        }
    }
}

pub struct Font(pub HFONT);

impl Font {
    pub fn new(height: i32, weight: i32) -> Font {
        let t = ws("Segoe UI Variable Text");
        let h = unsafe {
            CreateFontW(
                -height.max(1),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_TT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH,
                t.as_ptr(),
            )
        };
        Font(h)
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { DeleteObject(self.0) };
        }
    }
}

/// Coverage of a pixel (centre px, py) by a rounded rectangle, 0 to 1, edge anti-aliased over 1 px.
fn coverage(px: f32, py: f32, l: f32, t: f32, r: f32, b: f32, radius: f32) -> f32 {
    if r <= l || b <= t {
        return 0.0;
    }
    let half = radius.min((r - l) / 2.0).min((b - t) / 2.0).max(0.0);
    let qx = (px - (l + r) / 2.0).abs() - ((r - l) / 2.0 - half);
    let qy = (py - (t + b) / 2.0).abs() - ((b - t) / 2.0 - half);
    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - half;
    (0.5 - d).clamp(0.0, 1.0)
}

// --- Colours (0xRRGGBB) ---

/// Helper colour for dimming the edges of dimmed tiles (set from the theme via `mix` with k).
const BACKGROUND_DIM: u32 = 0x00_7F_7F_7F;

pub const fn hex(c: u32) -> u32 {
    c & 0x00FF_FFFF
}

/// COLORREF (0x00BBGGRR) from 0xRRGGBB.
pub fn cref(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

/// 0xRRGGBB from COLORREF.
pub fn from_cref(c: u32) -> u32 {
    cref(c)
}

pub fn mix(a: u32, b: u32, k: f32) -> u32 {
    if k <= 0.0 {
        return a & 0xFF_FFFF;
    }
    if k >= 1.0 {
        return b & 0xFF_FFFF;
    }
    let f = |s: u32| -> u32 {
        let x = ((a >> s) & 0xFF) as f32;
        let y = ((b >> s) & 0xFF) as f32;
        ((x + (y - x) * k).round() as u32).min(255) << s
    };
    f(16) | f(8) | f(0)
}

pub fn lighter(c: u32, k: f32) -> u32 {
    mix(c, 0xFF_FFFF, k)
}

pub fn darker(c: u32, k: f32) -> u32 {
    mix(c, 0x00_0000, k)
}

/// Relative luminance per WCAG (linear sRGB), 0 to 1.
pub fn luminance_wcag(c: u32) -> f32 {
    let lin = |s: u32| {
        let x = ((c >> s) & 0xFF) as f32 / 255.0;
        if x <= 0.039_28 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
}

/// Contrast of two colours per WCAG (1 to 21).
pub fn contrast(a: u32, b: u32) -> f32 {
    let (x, y) = (luminance_wcag(a), luminance_wcag(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Text on a colour: black or white, whichever has the higher contrast.
pub fn text_on(c: u32) -> u32 {
    if contrast(c, 0x10_10_10) >= contrast(c, 0xFF_FF_FF) {
        0x10_10_10
    } else {
        0xFF_FF_FF
    }
}

/// Colour saturation 0 to 1 (grey has 0).
pub fn saturation(c: u32) -> f32 {
    let r = ((c >> 16) & 0xFF) as f32;
    let g = ((c >> 8) & 0xFF) as f32;
    let b = (c & 0xFF) as f32;
    let max = r.max(g).max(b);
    if max <= 0.0 {
        0.0
    } else {
        (max - r.min(g).min(b)) / max
    }
}

/// Colour luminance 0 to 1 (to choose the text colour).
pub fn luminance(c: u32) -> f32 {
    let r = ((c >> 16) & 0xFF) as f32;
    let g = ((c >> 8) & 0xFF) as f32;
    let b = (c & 0xFF) as f32;
    (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
}

/// Window colours from the Windows theme.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub background: u32,
    pub panel: u32,
    pub line: u32,
    pub text: u32,
    pub muted: u32,
    pub faint: u32,
    pub above: u32,
    pub highlight: u32,
    pub text_on_highlight: u32,
    pub rast: u32,
    pub removed: u32,
    pub error: u32,
    pub data_dir: u32,
    pub dir_text: u32,
    pub male: u32,
    /// Folder icon in a list (yellow, as in Windows).
    pub folder_icon: u32,
}

impl Theme {
    pub fn from_windows() -> Theme {
        Theme::new(!light_theme(), highlight_color().map(from_cref))
    }

    pub fn new(dark: bool, accent: Option<u32>) -> Theme {
        // a grey Windows accent (dark grey, for example) would not show on a coloured map: then our own blue
        let accent = accent.filter(|&a| saturation(a) >= 0.25);
        if dark {
            // the accent must be light enough on a dark background
            let z = accent.map(|a| if luminance(a) < 0.45 { lighter(a, 0.45) } else { a }).unwrap_or(0x4C_C2_FF);
            Theme {
                dark,
                background: 0x1C_1C_1C,
                panel: 0x24_24_24,
                line: 0x38_38_38,
                text: 0xF2_F2_F2,
                muted: 0xA8_A8_A8,
                faint: 0x70_70_70,
                above: 0x30_30_30,
                highlight: z,
                text_on_highlight: text_on(z),
                rast: 0xFF_A2_4A,
                removed: 0x5F_D6_8E,
                error: 0xFF_7B_7B,
                data_dir: 0x3A_3A_3A,
                dir_text: 0xE8_E8_E8,
                male: 0x5C_5C_5C,
                folder_icon: 0xE8_B8_5A,
            }
        } else {
            let z = accent.map(|a| if luminance(a) > 0.55 { darker(a, 0.35) } else { a }).unwrap_or(0x00_5F_B8);
            Theme {
                dark,
                background: 0xF3_F3_F3,
                panel: 0xFF_FF_FF,
                line: 0xE0_E0_E0,
                text: 0x1B_1B_1B,
                muted: 0x5E_5E_5E,
                faint: 0x9C_9C_9C,
                above: 0xEE_EE_EE,
                highlight: z,
                text_on_highlight: text_on(z),
                rast: 0xC2_5E_00,
                removed: 0x10_7C_41,
                error: 0xC4_2B_1C,
                data_dir: 0xDA_DA_DA,
                dir_text: 0x1B_1B_1B,
                male: 0xB8_B8_B8,
                folder_icon: 0x00DC_A432,
            }
        }
    }
}

/// HICON from pixels (straight alpha, empty mask).
pub fn create_icon(px: &[u32], s: i32) -> HICON {
    let Some(mut p) = Canvas::new(s, s) else { return 0 };
    p.pixels_mut().copy_from_slice(px);
    unsafe {
        GdiFlush();
        let mask_bits = vec![0u8; (((s + 15) / 16) * 2 * s) as usize];
        let mask = CreateBitmap(s, s, 1, 1, mask_bits.as_ptr() as *const c_void);
        let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: p.bmp };
        let h = CreateIconIndirect(&ii);
        DeleteObject(mask);
        h
    }
}

/// .ico file with several sizes (no PNG, only BMP inside ICO) for a Start menu shortcut.
pub fn ico_file(sizes: &[i32]) -> Vec<u8> {
    let mut header: Vec<u8> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut shift = 6 + 16 * sizes.len();
    for &s in sizes {
        let px = icon_pixels(s);
        let mask_row = (((s + 31) / 32) * 4) as usize;
        let mut img: Vec<u8> = Vec::new();
        img.extend_from_slice(&40u32.to_le_bytes());
        img.extend_from_slice(&s.to_le_bytes());
        img.extend_from_slice(&(2 * s).to_le_bytes());
        img.extend_from_slice(&1u16.to_le_bytes());
        img.extend_from_slice(&32u16.to_le_bytes());
        img.extend_from_slice(&[0u8; 24]);
        for y in (0..s).rev() {
            for x in 0..s {
                img.extend_from_slice(&px[(y * s + x) as usize].to_le_bytes());
            }
        }
        img.extend(std::iter::repeat_n(0u8, mask_row * s as usize));
        let b = if s >= 256 { 0u8 } else { s as u8 };
        header.extend_from_slice(&[b, b, 0, 0]);
        header.extend_from_slice(&1u16.to_le_bytes());
        header.extend_from_slice(&32u16.to_le_bytes());
        header.extend_from_slice(&(img.len() as u32).to_le_bytes());
        header.extend_from_slice(&(shift as u32).to_le_bytes());
        shift += img.len();
        data.extend(img);
    }
    header.extend(data);
    header
}

/// Saves BGRA pixels as BMP (bottom up, 32 bit) to check the drawing.
pub fn save_bmp(path: &std::path::Path, px: &[u32], w: i32, h: i32) -> std::io::Result<()> {
    let size = (w * h * 4) as u32;
    let mut b: Vec<u8> = Vec::with_capacity(54 + size as usize);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(54 + size).to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&w.to_le_bytes());
    b.extend_from_slice(&h.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&size.to_le_bytes());
    b.extend_from_slice(&[0u8; 16]);
    for y in (0..h).rev() {
        for x in 0..w {
            b.extend_from_slice(&px[(y * w + x) as usize].to_le_bytes());
        }
    }
    std::fs::write(path, b)
}

// --- Additions for this app ---

/// Icon font: Segoe Fluent Icons (Windows 11), otherwise Segoe MDL2 Assets (Windows 10).
pub fn icon_font(height: i32, smoothed: bool) -> Font {
    let fluent = std::path::Path::new(r"C:\Windows\Fonts\SegoeIcons.ttf").exists();
    let t = ws(if fluent { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" });
    let quality = if smoothed { ANTIALIASED_QUALITY } else { CLEARTYPE_QUALITY };
    let h = unsafe {
        CreateFontW(-height.max(1), 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, quality, DEFAULT_PITCH, t.as_ptr())
    };
    Font(h)
}

pub const ICON_BLUE: u32 = 0x2F_6F_DB;

/// Tray icon s x s: sun from Segoe Fluent Icons, white on a dark taskbar, black on a light one (straight alpha).
pub fn tray_pixels(s: i32, light_taskbar: bool) -> Vec<u32> {
    let s = s.clamp(16, 256);
    let mut out = vec![0u32; (s * s) as usize];
    let Some(p) = Canvas::new(s, s) else { return out };
    p.fill(Bounds { x: 0, y: 0, w: s, h: s }, 0);
    let f = icon_font(s, true);
    p.text(&f, 0xFF_FF_FF, "\u{E706}", Bounds { x: 0, y: 0, w: s, h: s }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    let color = if light_taskbar { 0x00_00_00 } else { 0xFF_FF_FF };
    for (o, v) in out.iter_mut().zip(p.pixels().iter()) {
        let g = (((v >> 16) & 0xFF) + ((v >> 8) & 0xFF) + (v & 0xFF)) / 3;
        if g > 0 {
            *o = (g << 24) | color;
        }
    }
    out
}

impl Font {
    /// Font with a name (for example "Segoe UI Variable Display" for a heading).
    pub fn with_name(name: &str, height: i32, weight: i32) -> Font {
        let t = ws(name);
        let h = unsafe {
            CreateFontW(
                -height.max(1),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_TT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH,
                t.as_ptr(),
            )
        };
        Font(h)
    }
}

/// Window and shortcut icon s x s (BGRA, straight alpha): white sun from Segoe Fluent Icons on a blue rounded square.
pub fn icon_pixels(s: i32) -> Vec<u32> {
    let s = s.clamp(16, 256);
    let mut out = vec![0u32; (s * s) as usize];
    let Some(p) = Canvas::new(s, s) else { return out };
    p.fill(Bounds { x: 0, y: 0, w: s, h: s }, 0);
    let f = icon_font((s as f32 * 0.70) as i32, true);
    p.text(&f, 0xFF_FF_FF, "\u{E706}", Bounds { x: 0, y: 0, w: s, h: s }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    let px = p.pixels();
    let sf = s as f32;
    let half = sf * 0.22;
    for y in 0..s {
        for x in 0..s {
            let a = coverage(x as f32 + 0.5, y as f32 + 0.5, 0.0, 0.0, sf, sf, half);
            if a <= 0.0 {
                continue;
            }
            let v = px[(y * s + x) as usize];
            let g = (((v >> 16) & 0xFF) + ((v >> 8) & 0xFF) + (v & 0xFF)) as f32 / (3.0 * 255.0);
            let c = mix(ICON_BLUE, 0xFF_FF_FF, g);
            out[(y * s + x) as usize] = (((a * 255.0).round() as u32) << 24) | c;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "user32")]
    extern "system" {
        fn GetGuiResources(h: HANDLE, kind: u32) -> u32;
    }

    /// A font released before the canvas it drew on must not stay behind as a GDI object.
    #[test]
    fn font_is_released_before_canvas() {
        let count = || unsafe { GetGuiResources(GetCurrentProcess(), 0) } as i64;
        let before = count();
        for _ in 0..100 {
            let p = Canvas::new(40, 20).unwrap();
            let f = Font::new(14, FW_NORMAL);
            p.text(&f, 0xFF_FF_FF, "\u{C1}g", Bounds { x: 0, y: 0, w: 40, h: 20 }, DT_LEFT);
            p.width(&f, "\u{C1}g");
            drop(f);
            drop(p);
        }
        // the panel lives on and fonts of the old scale are dropped (App::fonts): the canvas must not hold them any more
        let p = Canvas::new(40, 20).unwrap();
        let mut cancelled = 0;
        for _ in 0..100 {
            let f = Font::new(14, FW_NORMAL);
            p.text(&f, 0xFF_FF_FF, "\u{C1}g", Bounds { x: 0, y: 0, w: 40, h: 20 }, DT_LEFT);
            let h = f.0;
            std::mem::forget(f);
            cancelled += (unsafe { DeleteObject(h) } != 0) as i32;
        }
        drop(p);
        let after = count();
        assert!(after - before < 50, "GDI objects before {before}, after {after}");
        assert_eq!(cancelled, 100, "DeleteObject of the font after drawing succeeded");
    }

    /// Text and fills outside the drawing area are not drawn.
    #[test]
    fn clip_limits_drawing() {
        let p = Canvas::new(20, 20).unwrap();
        p.fill(Bounds { x: 0, y: 0, w: 20, h: 20 }, 0x11);
        p.set_clip(Some(Bounds { x: 0, y: 10, w: 20, h: 10 }));
        p.fill(Bounds { x: 0, y: 0, w: 20, h: 20 }, 0x22);
        assert_eq!(p.pixels()[0], 0x11, "above the clip stays");
        assert_eq!(p.pixels()[15 * 20], 0x22);
        assert!(!p.visible(Bounds { x: 0, y: 0, w: 20, h: 10 }));
        p.set_clip(None);
        assert!(p.visible(Bounds { x: 0, y: 0, w: 20, h: 10 }));
    }

    #[test]
    fn icon() {
        let px = icon_pixels(32);
        assert_eq!(px.len(), 32 * 32);
        assert_eq!(px[0] >> 24, 0, "the corner is transparent");
        assert!(px.iter().any(|p| p & 0xFF_FF_FF == 0xFF_FF_FF || (p & 0xFF) > 0xF0), "the sun is white");
        let l = tray_pixels(16, false);
        assert!(l.iter().any(|p| p >> 24 > 0x80), "the sun in the tray is visible");
        assert_eq!(l[0] >> 24, 0);
        let ico = ico_file(&[16, 32]);
        assert_eq!(&ico[0..4], &[0, 0, 1, 0]);
    }
}
