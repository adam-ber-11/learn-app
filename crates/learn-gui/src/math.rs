//! LaTeX rendering for `$…$` math spans (M6c).
//!
//! [`latex_rust`] rasterizes math to PNG bytes (embedded STIX Two Math);
//! this module decodes them into egui textures, cached per
//! `(expression, display style, glyph color)` so repeated frames are free.
//! The cache is handed to `egui_commonmark`'s math callback
//! ([`app`](super::app) wires it up); on a parse/render failure the caller
//! falls back to the verbatim `$…$` text.

use std::collections::HashMap;

use eframe::egui;
use latex_rust::{Color as LatexColor, Dim, MathFont, PngOptions, latex_to_png};

/// Display math is laid out at a larger em than inline math.
const INLINE_PT: i64 = 13;
const BLOCK_PT: i64 = 16;
/// Rasterized at 4× the display size so text stays crisp on HiDPI panels.
const DPI: i64 = 288;

/// The math font + rendered-texture cache.
pub struct MathCache {
    font: Option<MathFont>,
    font_error: Option<String>,
    textures: HashMap<String, (egui::TextureHandle, egui::Vec2)>,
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

    /// The texture for `math` plus its display size **in points** — create
    /// on first sight, cached afterwards.
    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        math: &str,
        inline: bool,
        color: egui::Color32,
    ) -> Result<(egui::TextureHandle, egui::Vec2), String> {
        let font = self.font.as_ref().ok_or_else(|| {
            self.font_error
                .clone()
                .unwrap_or_else(|| "no math font".into())
        })?;

        let key = format!("{math}\u{0}{inline}\u{0}{color:?}");
        if let Some((handle, size)) = self.textures.get(&key) {
            return Ok((handle.clone(), *size));
        }

        let mut opts = PngOptions::new();
        opts.font_size_pt = Dim::from_i64(if inline { INLINE_PT } else { BLOCK_PT });
        opts.dpi = Dim::from_i64(DPI);
        opts.color = LatexColor::rgb(color.r(), color.g(), color.b());
        opts.display = !inline;
        let png = latex_to_png(math, font, &opts).map_err(|e| e.to_string())?;

        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or_default()];
        let out = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        if out.color_type != png::ColorType::Rgba {
            return Err(format!("unexpected png color type {:?}", out.color_type));
        }

        let size_px = [out.width as usize, out.height as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size_px, &buf);
        let handle = ctx.load_texture(
            format!("math-{}", self.textures.len()),
            image,
            egui::TextureOptions::LINEAR,
        );
        // PNG pixels were rasterized at `DPI` for a point-sized em: convert
        // back to points so the glyph matches the surrounding text size.
        let size_pt = egui::vec2(
            out.width as f32 * 72.0 / DPI as f32,
            out.height as f32 * 72.0 / DPI as f32,
        );
        self.textures.insert(key, (handle.clone(), size_pt));
        Ok((handle, size_pt))
    }
}

impl Default for MathCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_known_latex_to_a_texture() {
        let ctx = egui::Context::default();
        let mut cache = MathCache::new();
        assert!(cache.error().is_none(), "font loads: {:?}", cache.error());
        let (handle, size) = cache
            .texture(&ctx, r"x^2 + \frac{a}{b}", true, egui::Color32::BLACK)
            .expect("renders");
        assert!(size.x > 0.0 && size.y > 0.0);
        assert!(handle.resolution_vec2().x > 0.0);
    }

    #[test]
    fn second_call_hits_the_cache() {
        let ctx = egui::Context::default();
        let mut cache = MathCache::new();
        let (h1, _) = cache
            .texture(&ctx, r"\sqrt{n}", false, egui::Color32::BLACK)
            .unwrap();
        let (h2, _) = cache
            .texture(&ctx, r"\sqrt{n}", false, egui::Color32::BLACK)
            .unwrap();
        assert_eq!(h1.id(), h2.id(), "same texture handle");
        assert_eq!(cache.textures.len(), 1);
    }

    #[test]
    fn unsupported_latex_is_an_error_not_a_panic() {
        let ctx = egui::Context::default();
        let mut cache = MathCache::new();
        // \undefinedcommand is out of scope ⇒ Err (caller falls back).
        let err = cache.texture(&ctx, r"\undefinedcommand{x}", true, egui::Color32::BLACK);
        assert!(err.is_err());
    }
}
