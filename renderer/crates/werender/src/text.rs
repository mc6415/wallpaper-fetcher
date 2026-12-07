//! Text objects: their text laid out and drawn into a texture.
//!
//! Wallpaper Engine draws text glyph by glyph from an atlas with its `font`
//! shader. Here a whole text object becomes one picture: coverage in every
//! channel, which the same shader (without MSDF) colours with the layer's
//! colour and alpha. The picture is then a layer like any image, effects
//! included, and is drawn again only when the text changes (clocks change
//! once a second or minute).
//!
//! Sizes: point sizes are at 300 DPI (`lib.sceneScript.d.ts`), so a pixel
//! is `pointsize × 300 / 72`. The picture is the text plus `padding` on
//! each side.

use std::sync::Arc;

use ab_glyph::{Font, FontArc, Glyph, PxScale, ScaleFont, point};

/// Pixels per point.
pub const PIXELS_PER_POINT: f32 = 300.0 / 72.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub pointsize: f32,
    pub padding: f32,
    /// `left`, `center` or `right`.
    pub horizontal: String,
    /// `top`, `center` or `bottom`.
    pub vertical: String,
    /// Wrap lines longer than this many pixels.
    pub max_width: Option<f32>,
    /// Keep at most this many lines.
    pub max_rows: Option<usize>,
    /// End a cut line or text with "…".
    pub ellipsis: bool,
    /// The picture's size, when the scene fixes it: the text is aligned in
    /// it. None sizes the picture to the text.
    pub size: Option<[f32; 2]>,
}

/// A text object's picture: RGBA, coverage in every channel, top row first.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The fonts to draw with: the scene's, then fallbacks for characters it
/// lacks.
#[derive(Clone)]
pub struct Fonts {
    pub list: Vec<FontArc>,
}

impl Fonts {
    pub fn parse(data: Vec<u8>) -> Result<FontArc, String> {
        FontArc::try_from_vec(data).map_err(|e| e.to_string())
    }

    /// The font that has `c`, and its glyph.
    fn glyph(&self, c: char) -> Option<(usize, ab_glyph::GlyphId)> {
        self.list.iter().enumerate().find_map(|(i, f)| {
            let id = f.glyph_id(c);
            (id.0 != 0).then_some((i, id))
        })
    }
}

/// `PxScale` for a size in pixels per em.
fn scale_for(font: &FontArc, px_per_em: f32) -> PxScale {
    let em = font.units_per_em().unwrap_or(1000.0);
    PxScale::from(px_per_em * font.height_unscaled() / em)
}

struct Line {
    text: String,
    width: f32,
}

/// Width of `text` in pixels, with kerning.
fn measure(fonts: &Fonts, scales: &[PxScale], text: &str) -> f32 {
    let mut x = 0.0;
    let mut previous: Option<(usize, ab_glyph::GlyphId)> = None;
    for c in text.chars() {
        let Some((f, id)) = fonts.glyph(c).or_else(|| fonts.glyph('?')) else { continue };
        let font = fonts.list[f].as_scaled(scales[f]);
        if let Some((pf, pid)) = previous
            && pf == f
        {
            x += font.kern(pid, id);
        }
        x += font.h_advance(id);
        previous = Some((f, id));
    }
    x
}

/// Splits `text` into lines: at newlines, and at spaces to fit `max_width`.
fn lines(fonts: &Fonts, scales: &[PxScale], text: &str, style: &Style) -> Vec<Line> {
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        let paragraph = paragraph.trim_end_matches('\r');
        let Some(max) = style.max_width else {
            out.push(Line { text: paragraph.to_owned(), width: measure(fonts, scales, paragraph) });
            continue;
        };
        let mut current = String::new();
        for word in paragraph.split(' ') {
            let candidate = if current.is_empty() { word.to_owned() } else { format!("{current} {word}") };
            if !current.is_empty() && measure(fonts, scales, &candidate) > max {
                out.push(Line { width: measure(fonts, scales, &current), text: std::mem::replace(&mut current, word.to_owned()) });
            } else {
                current = candidate;
            }
        }
        out.push(Line { width: measure(fonts, scales, &current), text: current });
    }
    if let Some(rows) = style.max_rows
        && out.len() > rows.max(1)
    {
        out.truncate(rows.max(1));
        if style.ellipsis
            && let Some(last) = out.last_mut()
        {
            last.text.push('…');
            last.width = measure(fonts, scales, &last.text);
        }
    }
    out
}

/// Lays out and draws `text`.
pub fn draw(fonts: &Fonts, text: &str, style: &Style) -> Picture {
    let px_per_em = style.pointsize.max(1.0) * PIXELS_PER_POINT;
    let scales: Vec<PxScale> = fonts.list.iter().map(|f| scale_for(f, px_per_em)).collect();
    let Some(main) = fonts.list.first() else {
        return Picture { width: 1, height: 1, pixels: vec![0; 4] };
    };
    let metrics = main.as_scaled(scales[0]);
    let line_height = metrics.height() + metrics.line_gap();
    let lines = lines(fonts, &scales, text, style);
    let text_width = lines.iter().map(|l| l.width).fold(0.0, f32::max);
    let text_height = metrics.height() + line_height * (lines.len().max(1) - 1) as f32;
    let pad = style.padding.max(0.0);
    let [w, h] = style.size.unwrap_or([text_width + 2.0 * pad, text_height + 2.0 * pad]);
    let (width, height) = (w.ceil().clamp(1.0, 8192.0) as u32, h.ceil().clamp(1.0, 8192.0) as u32);
    let mut pixels = vec![0u8; (width * height * 4) as usize];

    let top = match style.vertical.as_str() {
        "top" => pad,
        "bottom" => h - pad - text_height,
        _ => (h - text_height) / 2.0,
    };
    for (row, line) in lines.iter().enumerate() {
        let left = match style.horizontal.as_str() {
            "left" => pad,
            "right" => w - pad - line.width,
            _ => (w - line.width) / 2.0,
        };
        let baseline = top + metrics.ascent() + line_height * row as f32;
        let mut x = left;
        let mut previous: Option<(usize, ab_glyph::GlyphId)> = None;
        for c in line.text.chars() {
            let Some((f, id)) = fonts.glyph(c).or_else(|| fonts.glyph('?')) else { continue };
            let font = fonts.list[f].as_scaled(scales[f]);
            if let Some((pf, pid)) = previous
                && pf == f
            {
                x += font.kern(pid, id);
            }
            let glyph = Glyph { id, scale: scales[f], position: point(x, baseline) };
            if let Some(outline) = fonts.list[f].outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                outline.draw(|gx, gy, coverage| {
                    let px = bounds.min.x as i32 + gx as i32;
                    let py = bounds.min.y as i32 + gy as i32;
                    if px >= 0 && py >= 0 && (px as u32) < width && (py as u32) < height {
                        let i = ((py as u32 * width + px as u32) * 4) as usize;
                        let v = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
                        let v = v.max(pixels[i]);
                        pixels[i..i + 4].copy_from_slice(&[v; 4]);
                    }
                });
            }
            x += font.h_advance(id);
            previous = Some((f, id));
        }
    }
    Picture { width, height, pixels }
}

/// Where a system font (`systemfont_arial`) is: through fontconfig, which
/// finds a look-alike when the font itself isn't installed.
pub fn system_font(name: &str) -> Option<std::path::PathBuf> {
    let family = name.strip_prefix("systemfont_").unwrap_or(name);
    let out = std::process::Command::new("fc-match").args(["--format=%{file}", family]).output().ok()?;
    let path = std::path::PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
    path.is_file().then_some(path)
}

/// Fallback fonts for characters a scene's font lacks: the system's sans
/// and, for symbols and CJK, what fontconfig offers.
pub fn fallbacks() -> Vec<Arc<Vec<u8>>> {
    ["sans-serif", "Noto Sans CJK SC", "Noto Sans Symbols2"]
        .iter()
        .filter_map(|n| system_font(n))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|p| std::fs::read(p).ok().map(Arc::new))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> Option<Fonts> {
        let path = system_font("sans-serif")?;
        Some(Fonts { list: vec![Fonts::parse(std::fs::read(path).ok()?).ok()?] })
    }

    fn style() -> Style {
        Style {
            pointsize: 10.0,
            padding: 4.0,
            horizontal: "left".into(),
            vertical: "center".into(),
            max_width: None,
            max_rows: None,
            ellipsis: false,
            size: None,
        }
    }

    #[test]
    fn sizes_to_the_text() {
        let Some(fonts) = fonts() else { return };
        let one = draw(&fonts, "12:34", &style());
        let two = draw(&fonts, "12:34\n56", &style());
        assert_eq!(one.width, two.width);
        assert!(two.height > one.height + 30);
        // Something was drawn, and the padding is empty.
        assert!(one.pixels.chunks(4).any(|p| p[0] > 200));
        assert!(one.pixels[..(one.width * 4 * 3) as usize].iter().all(|&v| v == 0));
    }

    #[test]
    fn wraps_and_cuts() {
        let Some(fonts) = fonts() else { return };
        let mut s = style();
        let wide = draw(&fonts, "one two three four", &s);
        s.max_width = Some(wide.width as f32 / 2.0);
        let wrapped = draw(&fonts, "one two three four", &s);
        assert!(wrapped.width < wide.width && wrapped.height > wide.height);
        s.max_rows = Some(1);
        let cut = draw(&fonts, "one two three four", &s);
        assert_eq!(cut.height, wide.height);
    }
}
