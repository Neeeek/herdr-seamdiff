//! Renders a screen buffer to SVG, PNG or text: used by `--snapshot` for
//! screenshots and for checking the layout without a terminal, and by the
//! snapshot tests (`tests/`), which compare the `.cells` form.

use std::fmt::Write;

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use crate::theme::{EDITOR_BG, EDITOR_FG};

const CW: f64 = 9.0;
const CH: f64 = 19.0;

fn hex(c: Color, default: Color) -> String {
    match c {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Reset => hex(default, EDITOR_FG),
        Color::Black => "#000000".into(),
        Color::White => "#ffffff".into(),
        _ => "#888888".into(),
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Block elements drawn as exact rectangles: (x, y, w, h) in cell fractions.
fn block_rect(sym: &str) -> Option<(f64, f64, f64, f64)> {
    let c = sym.chars().next()?;
    Some(match c {
        '▁'..='█' => {
            let n = (c as u32 - '▁' as u32 + 1) as f64 / 8.0;
            (0.0, 1.0 - n, 1.0, n)
        }
        '▔' => (0.0, 0.0, 1.0, 0.125),
        '▀' => (0.0, 0.0, 1.0, 0.5),
        '▐' => (0.5, 0.0, 0.5, 1.0),
        '▌' => (0.0, 0.0, 0.5, 1.0),
        '▎' => (0.0, 0.0, 0.25, 1.0),
        _ => return None,
    })
}

pub fn to_svg(buf: &Buffer) -> String {
    let a = buf.area;
    let (w, h) = (a.width as f64 * CW, a.height as f64 * CH);
    let mut out = String::new();
    let _ = writeln!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="ui-monospace, SFMono-Regular, Menlo, Consolas, DejaVu Sans Mono, monospace" font-size="14.5">"#
    );
    let _ = writeln!(
        out,
        r#"<rect width="{w}" height="{h}" fill="{}"/>"#,
        hex(EDITOR_BG, EDITOR_BG)
    );
    for y in a.top()..a.bottom() {
        let py = (y - a.y) as f64 * CH;
        // Background runs.
        let mut x = a.left();
        while x < a.right() {
            let bg = buf[(x, y)].bg;
            let start = x;
            while x < a.right() && buf[(x, y)].bg == bg {
                x += 1;
            }
            let _ = writeln!(
                out,
                r#"<rect x="{}" y="{py}" width="{}" height="{CH}" fill="{}"/>"#,
                (start - a.x) as f64 * CW,
                (x - start) as f64 * CW + 0.5,
                hex(bg, EDITOR_BG)
            );
        }
        // Glyphs.
        for x in a.left()..a.right() {
            let cell = &buf[(x, y)];
            let px = (x - a.x) as f64 * CW;
            if cell.modifier.contains(Modifier::UNDERLINED) {
                let _ = writeln!(
                    out,
                    r#"<rect x="{px}" y="{}" width="{}" height="1.2" fill="{}"/>"#,
                    py + CH - 1.5,
                    CW + 0.3,
                    hex(cell.underline_color, cell.fg)
                );
            }
            let sym = cell.symbol();
            if sym.is_empty() || sym == " " {
                continue;
            }
            let fg = hex(cell.fg, EDITOR_FG);
            if let Some((rx, ry, rw, rh)) = block_rect(sym) {
                let _ = writeln!(
                    out,
                    r#"<rect x="{}" y="{}" width="{}" height="{}" fill="{fg}"/>"#,
                    px + rx * CW,
                    py + ry * CH,
                    rw * CW + 0.3,
                    rh * CH + 0.3
                );
                continue;
            }
            let mut attrs = String::new();
            if cell.modifier.contains(Modifier::BOLD) {
                attrs.push_str(r#" font-weight="bold""#);
            }
            if cell.modifier.contains(Modifier::ITALIC) {
                attrs.push_str(r#" font-style="italic""#);
            }
            if cell.modifier.contains(Modifier::CROSSED_OUT) {
                attrs.push_str(r#" text-decoration="line-through""#);
            }
            let _ = writeln!(
                out,
                r#"<text x="{px}" y="{}" fill="{fg}"{attrs}>{}</text>"#,
                py + CH * 0.74,
                esc(sym)
            );
        }
    }
    out.push_str("</svg>\n");
    out
}

/// The screen as plain text, one line per row (for tests and quick checks).
pub fn to_text(buf: &Buffer) -> String {
    let a = buf.area;
    let mut out = String::new();
    for y in a.top()..a.bottom() {
        let mut line = String::new();
        for x in a.left()..a.right() {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Marks for the background map of [`to_cells`], in order of first use.
const MARKS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// The screen as text, then a map of the background colors: one mark a cell,
/// with a legend naming each mark's color. Text and colors stay readable in
/// a diff, and the map does not depend on syntax highlighting, which takes
/// its time on a background thread.
pub fn to_cells(buf: &Buffer) -> String {
    let a = buf.area;
    let mut out = to_text(buf);
    let mut colors: Vec<String> = Vec::new();
    out.push_str("--- backgrounds\n");
    for y in a.top()..a.bottom() {
        for x in a.left()..a.right() {
            let c = hex(buf[(x, y)].bg, EDITOR_BG);
            let i = colors.iter().position(|k| *k == c).unwrap_or_else(|| {
                colors.push(c);
                colors.len() - 1
            });
            out.push(MARKS.get(i).map_or('?', |&m| char::from(m)));
        }
        out.push('\n');
    }
    out.push_str("--- legend\n");
    for (i, c) in colors.iter().enumerate() {
        let m = MARKS.get(i).map_or('?', |&m| char::from(m));
        let _ = writeln!(out, "{m} {c}");
    }
    out
}

fn rgb(c: Color, default: Color) -> [u8; 3] {
    match c {
        Color::Rgb(r, g, b) => [r, g, b],
        Color::Reset => rgb(default, EDITOR_FG),
        _ => [0x88, 0x88, 0x88],
    }
}

/// A rough PNG of the screen without any font: backgrounds and block
/// elements are exact, text is drawn as bars in its color. Enough to judge
/// layout and colors where no SVG renderer is installed.
pub fn to_png(buf: &Buffer) -> Vec<u8> {
    const W: usize = 7;
    const H: usize = 14;
    let a = buf.area;
    let (iw, ih) = (a.width as usize * W, a.height as usize * H);
    let mut px = vec![0u8; iw * ih * 3];
    let mut rect = |x0: usize, y0: usize, w: usize, h: usize, c: [u8; 3]| {
        for y in y0..(y0 + h).min(ih) {
            for x in x0..(x0 + w).min(iw) {
                px[(y * iw + x) * 3..(y * iw + x) * 3 + 3].copy_from_slice(&c);
            }
        }
    };
    for y in a.top()..a.bottom() {
        for x in a.left()..a.right() {
            let cell = &buf[(x, y)];
            let (cx, cy) = ((x - a.x) as usize * W, (y - a.y) as usize * H);
            rect(cx, cy, W, H, rgb(cell.bg, EDITOR_BG));
            if cell.modifier.contains(Modifier::UNDERLINED) {
                rect(cx, cy + H - 1, W, 1, rgb(cell.underline_color, cell.fg));
            }
            let sym = cell.symbol();
            if sym.is_empty() || sym == " " {
                continue;
            }
            let fg = rgb(cell.fg, EDITOR_FG);
            if let Some((rx, ry, rw, rh)) = block_rect(sym) {
                let f = |v: f64, n: usize| (v * n as f64).round() as usize;
                rect(
                    cx + f(rx, W),
                    cy + f(ry, H),
                    f(rw, W).max(1),
                    f(rh, H).max(1),
                    fg,
                );
            } else if sym == "─" {
                rect(cx, cy + H / 2, W, 1, fg);
            } else if sym == "│" {
                rect(cx + W / 2, cy, 1, H, fg);
            } else {
                rect(cx + 1, cy + 4, W - 2, H - 7, fg);
            }
        }
    }
    encode_png(iw as u32, ih as u32, &px)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// RGB PNG with an uncompressed (stored) deflate stream.
fn encode_png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w as usize * 3 + 1) * h as usize);
    for row in rgb.chunks(w as usize * 3) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in &raw {
        s1 = (s1 + b as u32) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    z.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}
