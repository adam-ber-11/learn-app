//! LaTeX rendering for `$…$` math spans (M6c).
//!
//! [`latex_rust`] lays the expression out (TeX-faithful, exact rationals)
//! and rasterizes it to PNG bytes (embedded STIX Two Math); this module
//! decodes them into egui textures, **box-downsampled to the exact
//! device-pixel grid** the texture will be displayed on (sampling is then
//! 1:1 — bilinear over a 4× raster alone aliases thin strokes), cached per
//! `(expression, display style, glyph color, scale factor)` so repeated
//! frames are free. The cache is handed to `egui_commonmark`'s math
//! callback ([`app`](super::app) wires it up); on a parse/render failure
//! the caller falls back to the verbatim `$…$` text.
//!
//! The PNG is cropped tight to the formula's ink, so each expression's
//! baseline sits at a different height inside it: [`MathImage`] paints the
//! cached texture so the formula baseline lands on the surrounding text's
//! baseline (`$$…$$` display equations centre in the available width).

use std::collections::HashMap;

use eframe::egui;
use latex_rust::{
    Color as LatexColor, Dim, MathFont, MathStyle, PngOptions, layout_with_em_size_pt, parse,
    render_png,
};

/// Display math is laid out at a larger em than inline math.
const INLINE_PT: i64 = 13;
const BLOCK_PT: i64 = 16;
/// Rasterized at 4× the display size so text stays crisp on HiDPI panels.
const DPI: i64 = 288;
/// Thin space (points) around the ink so tight-cropped glyphs do not touch
/// the neighbouring text — KaTeX's default mathspace.
const SPAN_PAD_PT: f32 = 1.5;

/// The math font + rendered-texture cache.
pub struct MathCache {
    font: Option<MathFont>,
    font_error: Option<String>,
    textures: HashMap<String, (egui::TextureHandle, egui::Vec2, f32)>,
}

impl MathCache {
    /// Build the cache; a font-load failure is kept as [`MathCache::error`]
    /// and every expression then renders via the verbatim fallback.
    pub fn new() -> Self {
        match MathFont::stix_two_math() {
            Ok(font) => Self {
                font: Some(font),
                font_error: None,
                textures: HashMap::new(),
            },
            Err(e) => Self {
                font: None,
                font_error: Some(e.to_string()),
                textures: HashMap::new(),
            },
        }
    }

    /// Why the font failed to load, if it did.
    pub fn error(&self) -> Option<&str> {
        self.font_error.as_deref()
    }

    /// Drop every cached texture. The cache keys by glyph color, so a theme
    /// switch would otherwise re-rasterize every formula *and* keep the old
    /// palette's textures around for the process lifetime; the app calls
    /// this on theme change to bound the cache's growth.
    pub fn clear(&mut self) {
        self.textures.clear();
    }

    /// The texture for `math` plus its display size **in points** and the
    /// distance from the raster's top edge to the formula's **baseline**
    /// (points) — create on first sight, cached afterwards. The raster is
    /// box-downsampled to the context's device-pixel grid, so the scale
    /// factor is part of the cache key.
    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        math: &str,
        inline: bool,
        color: egui::Color32,
    ) -> Result<(egui::TextureHandle, egui::Vec2, f32), String> {
        let font = self.font.as_ref().ok_or_else(|| {
            self.font_error
                .clone()
                .unwrap_or_else(|| "no math font".into())
        })?;

        let ppp = ctx.pixels_per_point();
        let key = format!("{math}\u{0}{inline}\u{0}{color:?}\u{0}{}", ppp.to_bits());
        if let Some((handle, size, baseline)) = self.textures.get(&key) {
            return Ok((handle.clone(), *size, *baseline));
        }

        let em_pt = if inline { INLINE_PT } else { BLOCK_PT };
        // Layout before rasterizing: the box carries the baseline metrics
        // (`height` above the baseline, in em) that the tight-cropped PNG
        // otherwise hides.
        let ast = parse(math).map_err(|e| e.to_string())?;
        let style = if inline {
            MathStyle::Text
        } else {
            MathStyle::Display
        };
        let tree = layout_with_em_size_pt(&ast, font, style, &Dim::from_i64(em_pt))
            .map_err(|e| e.to_string())?;
        let baseline_from_top = f32::from_bits(tree.height.to_ieee32_bits()) * em_pt as f32;

        let mut opts = PngOptions::new();
        opts.font_size_pt = Dim::from_i64(em_pt);
        opts.dpi = Dim::from_i64(DPI);
        opts.color = LatexColor::rgb(color.r(), color.g(), color.b());
        opts.display = !inline;
        let png = render_png(&tree, font, &opts).map_err(|e| e.to_string())?;

        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or_default()];
        let out = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        if out.color_type != png::ColorType::Rgba {
            return Err(format!("unexpected png color type {:?}", out.color_type));
        }

        // Box-downsample to the device-pixel grid (1:1 sampling — crisp at
        // any scale factor); never *up*sample past the raster.
        let (tw, th) = device_pixel_size(out.width as usize, out.height as usize, ppp);
        let (w, h, buf) = if tw < out.width as usize || th < out.height as usize {
            (
                tw,
                th,
                box_downsample(&buf, out.width as usize, out.height as usize, tw, th),
            )
        } else {
            (out.width as usize, out.height as usize, buf)
        };

        let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &buf);
        let handle = ctx.load_texture(
            format!("math-{}", self.textures.len()),
            image,
            egui::TextureOptions::LINEAR,
        );
        // Points, snapped to the texel grid: the widget draws `size` points
        // ⇒ exactly `size × ppp` device pixels ⇒ 1:1 texel mapping.
        let size = egui::vec2(w as f32 / ppp, h as f32 / ppp);
        self.textures
            .insert(key, (handle.clone(), size, baseline_from_top));
        Ok((handle, size, baseline_from_top))
    }
}

impl Default for MathCache {
    fn default() -> Self {
        Self::new()
    }
}

/// The device-pixel size a `DPI`-rasterized `src_w × src_h` image is
/// displayed at: `size_pt = px · 72/DPI`, then `× ppp`, rounded.
fn device_pixel_size(src_w: usize, src_h: usize, ppp: f32) -> (usize, usize) {
    let to_pt = 72.0 / DPI as f32;
    let px = |n: usize| ((n as f32 * to_pt * ppp).round() as usize).max(1);
    (px(src_w), px(src_h))
}

/// Area-average box filter over straight-alpha RGBA8: each output pixel
/// averages the source texels it overlaps, weighting colour by alpha so
/// transparent margins never bleed black into the ink.
fn box_downsample(src: &[u8], w: usize, h: usize, tw: usize, th: usize) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    for oy in 0..th {
        let y0 = oy as f64 * h as f64 / th as f64;
        let y1 = (oy + 1) as f64 * h as f64 / th as f64;
        for ox in 0..tw {
            let x0 = ox as f64 * w as f64 / tw as f64;
            let x1 = (ox + 1) as f64 * w as f64 / tw as f64;
            let (mut pr, mut pg, mut pb, mut pa) = (0.0f64, 0.0, 0.0, 0.0);
            for sy in (y0.floor() as usize).min(h - 1)..(y1.ceil() as usize).min(h) {
                let wy = (y1.min(sy as f64 + 1.0) - y0.max(sy as f64)).max(0.0);
                for sx in (x0.floor() as usize).min(w - 1)..(x1.ceil() as usize).min(w) {
                    let wx = (x1.min(sx as f64 + 1.0) - x0.max(sx as f64)).max(0.0);
                    let wgt = wx * wy;
                    if wgt == 0.0 {
                        continue;
                    }
                    let i = (sy * w + sx) * 4;
                    let a = src[i + 3] as f64 / 255.0;
                    pr += src[i] as f64 * a * wgt;
                    pg += src[i + 1] as f64 * a * wgt;
                    pb += src[i + 2] as f64 * a * wgt;
                    pa += a * wgt;
                }
            }
            // The output pixel's total weight is its source-space area.
            let area = (x1 - x0) * (y1 - y0);
            let j = (oy * tw + ox) * 4;
            // `pa == 0` (fully transparent) ⇒ NaN ⇒ 0 via `as u8`.
            out[j] = (pr / pa).round().clamp(0.0, 255.0) as u8;
            out[j + 1] = (pg / pa).round().clamp(0.0, 255.0) as u8;
            out[j + 2] = (pb / pa).round().clamp(0.0, 255.0) as u8;
            out[j + 3] = ((pa / area) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Places a cached formula texture **on the text baseline**.
///
/// `egui::Image` top-aligns the tight-cropped PNG, but each formula's
/// baseline sits at a different height inside it (`\pi`'s is ~6 pt from the
/// top, a fraction's ~12 pt) — so inline math would ride above or below the
/// surrounding text. This widget reserves the row like `Image` does (growing
/// it to fit the formula's depth below the baseline, TeX style) and paints
/// at `text ascent − baseline_from_top`, putting the baselines in line.
/// [`display`](MathImage::display) equations centre in the available width.
pub struct MathImage {
    /// Cached texture from [`MathCache::texture`].
    pub handle: egui::TextureHandle,
    /// Display size of the formula's ink, in points.
    pub size: egui::Vec2,
    /// Distance from the raster's top edge to the formula baseline, points.
    pub baseline_from_top: f32,
    /// `$$…$$` display math: centre within the available width.
    pub display: bool,
}

impl egui::Widget for MathImage {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let (ascent, row_height) = text_row_metrics(ui);
        // The line grows to fit the formula's depth below the baseline
        // (ascent + depth) but never shrinks below the row it sits in.
        let depth = (self.size.y - self.baseline_from_top).max(0.0);
        let height = row_height.max(ascent + depth).max(self.size.y);
        let width = self.size.x + 2.0 * SPAN_PAD_PT;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(
                if self.display {
                    ui.available_width()
                } else {
                    width
                },
                height,
            ),
            egui::Sense::hover(),
        );
        let x = rect.min.x
            + if self.display {
                (rect.width() - width).max(0.0) / 2.0 + SPAN_PAD_PT
            } else {
                SPAN_PAD_PT
            };
        let y = rect.min.y + ascent - self.baseline_from_top;
        ui.painter().image(
            self.handle.id(),
            egui::Rect::from_min_size(egui::pos2(x, y), self.size),
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        response
    }
}

/// Ascent + row height of the text style a math span sits in, probed with a
/// throwaway single-line galley (egui caches galleys, so repeat calls are a
/// hash lookup). The ascent is the galley's *placed* baseline (`glyph.pos.y`
/// — what egui actually paints on, including its pixel rounding), not the
/// raw font ascent. Commonmark sizes headings via rich-text *sections*, so
/// the ui's own text style is the body style — the right baseline for inline
/// math even inside a heading row.
fn text_row_metrics(ui: &egui::Ui) -> (f32, f32) {
    let font_id = egui::FontSelection::Default.resolve(ui.style());
    let galley = ui.ctx().fonts_mut(|fonts| {
        fonts.layout_job(egui::text::LayoutJob::simple_singleline(
            "xgp".to_owned(),
            font_id,
            egui::Color32::WHITE,
        ))
    });
    let ascent = galley
        .rows
        .first()
        .and_then(|placed| placed.row.glyphs.first())
        .map(|glyph| glyph.pos.y)
        .unwrap_or(0.0);
    (ascent, galley.rect.height())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_known_latex_to_a_texture() {
        let ctx = egui::Context::default();
        let mut cache = MathCache::new();
        assert!(cache.error().is_none(), "font loads: {:?}", cache.error());
        let (handle, size, baseline) = cache
            .texture(&ctx, r"x^2 + \frac{a}{b}", true, egui::Color32::BLACK)
            .expect("renders");
        assert!(size.x > 0.0 && size.y > 0.0);
        assert!(handle.resolution_vec2().x > 0.0);
        // The baseline is inside the tight-cropped raster (±1 pt: the
        // device-pixel grid rounds, and zero-depth formulas can land under).
        assert!(
            baseline >= 0.0 && baseline <= size.y + 1.0,
            "baseline {baseline} within {}",
            size.y
        );
    }

    #[test]
    fn second_call_hits_the_cache() {
        let ctx = egui::Context::default();
        let mut cache = MathCache::new();
        let (h1, ..) = cache
            .texture(&ctx, r"\sqrt{n}", false, egui::Color32::BLACK)
            .unwrap();
        let (h2, ..) = cache
            .texture(&ctx, r"\sqrt{n}", false, egui::Color32::BLACK)
            .unwrap();
        assert_eq!(h1.id(), h2.id(), "same texture handle");
        assert_eq!(cache.textures.len(), 1);
    }

    #[test]
    fn device_pixel_size_targets_the_screen_grid() {
        // 551×154 px at 288 dpi = 137.75×38.5 pt; ×1.0 → 138×39, ×2.0 → 276×77.
        assert_eq!(device_pixel_size(551, 154, 1.0), (138, 39));
        assert_eq!(device_pixel_size(551, 154, 2.0), (276, 77));
        // A scale factor ≥ the raster ratio never upsamples past the source.
        assert_eq!(device_pixel_size(23, 81, 4.0), (23, 81));
    }

    #[test]
    fn box_downsample_preserves_coverage() {
        // A fully opaque block stays opaque.
        let out = box_downsample(&[255u8; 4 * 4 * 4], 4, 4, 2, 2);
        assert!(out.iter().all(|&c| c == 255));
        // Fully transparent stays transparent (alpha 0 ⇒ rgb 0, not black).
        let out = box_downsample(&[0u8; 4 * 4 * 4], 4, 4, 2, 2);
        assert!(out.chunks(4).all(|px| px[3] == 0));
        // Half ink, half air ⇒ ~half alpha, ink colour preserved.
        let mut src = vec![0u8; 4 * 4 * 4];
        for (k, px) in src.chunks_mut(4).enumerate() {
            if k % 2 == 0 {
                px.copy_from_slice(&[10, 200, 30, 255]); // opaque ink
            }
            // odd texels stay transparent (rgb 0, a 0) — the premultiplied
            // average must not bleed that black into the ink.
        }
        let out = box_downsample(&src, 4, 4, 2, 2);
        assert!(out.chunks(4).all(|px| (40..=215).contains(&px[3])));
        assert!(
            out.chunks(4)
                .all(|px| px[0] == 10 && px[1] == 200 && px[2] == 30)
        );
    }

    #[test]
    fn texture_is_downsampled_to_the_screen_grid() {
        let ctx = egui::Context::default(); // ppp = 1.0
        let mut cache = MathCache::new();
        let (handle, size, baseline) = cache
            .texture(&ctx, r"\frac{a}{b}", true, egui::Color32::BLACK)
            .unwrap();
        // The 4× raster (23×81 px) is box-filtered onto the 1× grid, and
        // `size` is exactly that texel grid in points (1:1 sampling).
        assert!(handle.resolution_vec2().x < 23.0);
        assert!(handle.resolution_vec2().y < 81.0);
        assert!((size.x - handle.resolution_vec2().x).abs() < 0.01);
        assert!((size.y - handle.resolution_vec2().y).abs() < 0.01);
        assert!(baseline > 0.0 && baseline <= size.y);
    }

    #[test]
    fn unsupported_latex_is_an_error_not_a_panic() {
        let ctx = egui::Context::default();
        let mut cache = MathCache::new();
        // \undefinedcommand is out of scope ⇒ Err (caller falls back).
        let err = cache.texture(&ctx, r"\undefinedcommand{x}", true, egui::Color32::BLACK);
        assert!(err.is_err());
    }

    /// Collect the `$…$` (inline) and `$$…$$` (display) math spans of one
    /// text, in order, skipping `` `code` `` spans and `\$` escapes.
    fn math_spans(text: &str) -> Vec<(String, bool)> {
        let b = text.as_bytes();
        let mut spans = Vec::new();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'`' => {
                    // Inline code: skip to the closing backtick run.
                    while i < b.len() && b[i] != b'`' {
                        i += 1;
                    }
                    i += 1;
                }
                b'\\' if b.get(i + 1) == Some(&b'$') => i += 2, // `\$`
                b'$' => {
                    let display = b.get(i + 1) == Some(&b'$');
                    let open = if display { i + 2 } else { i + 1 };
                    let close = if display {
                        (open..b.len().saturating_sub(1))
                            .find(|&j| b[j] == b'$' && b.get(j + 1) == Some(&b'$'))
                    } else {
                        (open..b.len()).find(|&j| b[j] == b'$')
                    };
                    let Some(close) = close else { break };
                    spans.push((text[open..close].trim().to_string(), !display));
                    i = close + if display { 2 } else { 1 };
                }
                _ => i += 1,
            }
        }
        spans
    }

    /// The showcase course (`courses/latex.toml`) promises *rendered* math:
    /// every `$…$` / `$$…$$` span must rasterize through the real pipeline
    /// — a verbatim fallback in a LaTeX demo would be lying.
    #[test]
    fn showcase_course_renders_every_math_span() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/latex.toml");
        let course = learn_core::loader::load_file(&path).expect("latex.toml loads");

        // Every text field the UIs render through [`super::MathCache`].
        let mut texts: Vec<&str> = Vec::new();
        for lesson in &course.lessons {
            texts.push(&lesson.body);
        }
        for ex in &course.exercises {
            texts.extend(ex.prompt.iter().map(String::as_str));
            texts.extend(ex.explanation.iter().map(String::as_str));
            texts.extend(ex.hints.iter().map(String::as_str));
            if let learn_core::model::ExerciseKind::Flashcard { front, back } = &ex.kind {
                texts.push(front);
                texts.push(back);
            }
        }

        let spans: Vec<(String, bool)> = texts.iter().flat_map(|t| math_spans(t)).collect();
        assert!(
            spans.len() >= 40,
            "the showcase carries lots of math, got {}",
            spans.len()
        );

        let ctx = egui::Context::default();
        let mut cache = MathCache::new();
        assert!(cache.error().is_none(), "font loads: {:?}", cache.error());
        for (expr, inline) in &spans {
            let (handle, size, baseline) = cache
                .texture(&ctx, expr, *inline, egui::Color32::BLACK)
                .unwrap_or_else(|e| panic!("span `{expr}` must render: {e}"));
            assert!(size.x > 0.0 && size.y > 0.0, "span `{expr}` sized");
            assert!(handle.resolution_vec2().x > 0.0, "span `{expr}` rasterized");
            assert!(
                baseline >= 0.0 && baseline <= size.y + 1.0,
                "span `{expr}` baseline inside the raster"
            );
        }
    }
}
