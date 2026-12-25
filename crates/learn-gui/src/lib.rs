//! `learn-gui` — the egui front end (M6).
//!
//! Drives the same [`Engine`](learn_core::engine) the CLI session loop
//! does; nothing here leaks back into the core. Layering rule
//! (ARCHITECTURE §1): the GUI maps display shuffles to canonical
//! [`UserAnswer`](learn_core::grading::UserAnswer)s itself.
//!
//! - [`answer`] — pure display-position → `UserAnswer` mapping (no egui,
//!   unit-tested without a window).
//! - [`app`] — the [`eframe::App`] shell: nav, header/theme switcher,
//!   banner + theme plumbing, the persisted-preference enums and the
//!   phase vocabulary ([`app::Phase`]).
//! - [`screens`] — the session flow (course picker, per-kind exercise
//!   widgets, feedback, summary screens), dashboard/progress tracker,
//!   course browser (+ add/merge/remove dialogs), lesson reading,
//!   session history, settings.
//! - [`theme`] — palettes → egui visuals/style/fonts (multiple themes).
//! - [`math`] — LaTeX `$…$` rendering via `latex-rust` (cached textures).
//! - [`charts`] — hand-drawn heatmap / bar chart / sparkline / badges.
//! - [`widgets`] — per-kind input widgets + the shared chrome (primary
//!   button, expand/collapse toolbar).
//! - [`dialogs`] — file dialogs, one API on native (blocking) and wasm
//!   (async + scratch files); the web build's browser-storage seam.
//!
//! The root `learn` binary launches this crate via [`run`] when invoked
//! without a subcommand.

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use learn_core::model::course::Course;

pub mod answer;
pub mod app;
pub mod charts;
pub(crate) mod dialogs;
pub mod math;
#[cfg(test)]
mod render_tests;
pub mod screens;
pub mod theme;
pub mod widgets;

/// Raster twin of `packaging/learn.svg`, embedded so the window/taskbar
/// icon and the in-app header mark work from any install location (the
/// desktop file covers menus).
const ICON_PNG: &[u8] = include_bytes!("../../../packaging/learn.png");

/// The embedded app icon as RGBA pixels (`None` on any decode hiccup).
pub(crate) fn icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(ICON_PNG))
        .read_info()
        .ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    Some((buf, info.width, info.height))
}

/// Window/taskbar icon; `None` (⇒ OS default icon) when undecodable, so a
/// broken icon never blocks the GUI. Native only — the wasm page gets its
/// favicon from `index.html`.
#[cfg(not(target_arch = "wasm32"))]
fn window_icon() -> Option<eframe::egui::IconData> {
    let (rgba, width, height) = icon_rgba()?;
    Some(eframe::egui::IconData {
        rgba,
        width,
        height,
    })
}

/// Pre-filtered twin of [`icon_rgba`] for the small in-app header mark.
///
/// The GPU back end uploads textures without mipmaps, so minifying the
/// 512×512 master to the ~26pt header size on the GPU alone aliases into
/// jagged speckle. Box-averaging the pixels down on the CPU once (at
/// startup, cached) keeps the mark crisp: 64px is ≥ 1:1 against the
/// mark's rendered size at any sane scale factor (26–52 physical px),
/// so the GPU only ever mildly minifies.
pub(crate) fn header_icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    const HEADER_ICON_SIZE: u32 = 64;
    let (rgba, width, height) = icon_rgba()?;
    if width <= HEADER_ICON_SIZE && height <= HEADER_ICON_SIZE {
        return Some((rgba, width, height));
    }
    let (tw, th) = (HEADER_ICON_SIZE, HEADER_ICON_SIZE);
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for ty in 0..th {
        // Integer source-box edges; the master is an exact multiple of
        // the target, so every box has the same area.
        let (sy0, sy1) = (ty * height / th, (ty + 1) * height / th);
        for tx in 0..tw {
            let (sx0, sx1) = (tx * width / tw, (tx + 1) * width / tw);
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for sy in sy0..sy1 {
                let row = sy as usize * width as usize;
                for sx in sx0..sx1 {
                    let i = (row + sx as usize) * 4;
                    for (a, v) in acc.iter_mut().zip(&rgba[i..i + 4]) {
                        *a += *v as u32;
                    }
                    n += 1;
                }
            }
            let o = ((ty * tw + tx) * 4) as usize;
            let inv = if n == 0 { 1.0 } else { 1.0 / n as f32 };
            for (a, v) in out[o..o + 4].iter_mut().zip(acc) {
                *a = (v as f32 * inv).round() as u8;
            }
        }
    }
    Some((out, tw, th))
}

/// Run the GUI over `courses`, persisting progress to `db_path` and
/// managing course files inside `courses_dir` (the Courses tab's add /
/// remove flow).
///
/// Blocks until the window closes. Path resolution (`--db` / `--courses` /
/// `learn.toml`) happens before the call — see [`learn_core::config::Config`].
///
/// Native entry only — the wasm build (`crates/learn-web`) drives
/// [`eframe::WebRunner`] directly (browsers have no window to block on).
#[cfg(not(target_arch = "wasm32"))]
pub fn run(courses: Vec<Course>, db_path: PathBuf, courses_dir: PathBuf) -> eframe::Result {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1080.0, 760.0])
        .with_min_inner_size([780.0, 540.0])
        .with_title("learn — study sessions");
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "learn",
        options,
        Box::new(move |_cc| Ok(Box::new(app::LearnApp::new(courses, db_path, courses_dir)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The header mark must be the pre-filtered small raster (the GPU
    /// back end has no texture mipmaps): right size, full RGBA buffer —
    /// and the box average must preserve the master's mean colour per
    /// channel (rounding only).
    #[test]
    fn header_icon_downscale_preserves_mean_colour() {
        let (big, w, h) = icon_rgba().expect("master icon decodes");
        let (small, sw, sh) = header_icon_rgba().expect("header raster");
        assert_eq!((w, h), (512, 512));
        assert_eq!((sw, sh), (64, 64));
        assert_eq!(small.len(), 64 * 64 * 4);
        let mean = |px: &[u8], c: usize| -> f32 {
            px.iter().skip(c).step_by(4).map(|&v| v as f32).sum::<f32>() / (px.len() / 4) as f32
        };
        for c in 0..4 {
            assert!(
                (mean(&big, c) - mean(&small, c)).abs() <= 1.0,
                "channel {c}: master {:?} vs header {:?}",
                mean(&big, c),
                mean(&small, c)
            );
        }
    }
}
