//! Theme system (M6b) — palettes → egui `Visuals` + `Style` + fonts.
//!
//! Everything here is a **pure builder**: `visuals(&palette)` and
//! `style(&palette)` take colors and return egui types, so the whole theme
//! is unit-testable headless (no window). [`apply`] is the one call that
//! touches a [`egui::Context`]; [`font_definitions`] bundles the app fonts.
//!
//! Themes: `light` (default — "ink & teal on warm paper"), `dark` (warm
//! charcoal), `paper` (sepia + terracotta, long study sessions),
//! `contrast` (near-black + yellow, accessibility), plus the extravagant
//! pack — `synthwave` (violet night + magenta/cyan neon), `sakura` (soft
//! blush pink), `bubblegum` (bold candy pink), `arcade` (black + electric
//! green) and `deco` (espresso green + antique gold). Plus `"system"` —
//! follow the OS light/dark preference ([`resolve`]).

use std::collections::BTreeMap;

use eframe::egui;
use egui::text::LayoutJob;
use egui::{
    Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontSelection,
    Margin, RichText, Shadow, Stroke, Style, TextStyle, Visuals, WidgetText, vec2,
};

/// Per-channel linear blend — the shared copy lives in [`super::charts`].
use super::charts::mix;

/// Pref value meaning "follow the OS theme" (see [`resolve`]).
pub const SYSTEM: &str = "system";

/// The font family heading text uses (IBM Plex Sans SemiBold).
pub const SEMIBOLD_FAMILY: &str = "ibm-plex-semibold";

/// A named theme. Stored in the `prefs` table under [`crate`-side
/// `PREF_THEME`](learn_core::engine::session::PREF_THEME) by [`name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeId {
    /// Warm off-white background, deep-teal accent — the default.
    #[default]
    Light,
    /// Warm charcoal background, bright-teal accent.
    Dark,
    /// Sepia paper with a terracotta accent — calm, bookish.
    Paper,
    /// Near-black + white + yellow, thick separators — accessibility.
    Contrast,
    /// Deep violet night with hot magenta + cyan neon — the 80s, reloaded.
    Synthwave,
    /// Blush-cream paper with a deep rose accent — soft sakura pink.
    Sakura,
    /// Candy-pink surfaces with a deep magenta accent — bold bubblegum.
    Bubblegum,
    /// Near-black cabinet + electric green, purple links — arcade CRT.
    Arcade,
    /// Espresso-green surfaces with an antique gold accent — gilded deco.
    Deco,
}

impl ThemeId {
    /// Every theme, in switcher order.
    pub const ALL: [ThemeId; 9] = [
        ThemeId::Light,
        ThemeId::Dark,
        ThemeId::Paper,
        ThemeId::Contrast,
        ThemeId::Synthwave,
        ThemeId::Sakura,
        ThemeId::Bubblegum,
        ThemeId::Arcade,
        ThemeId::Deco,
    ];

    /// The persisted name (`prefs` value).
    pub fn name(self) -> &'static str {
        match self {
            ThemeId::Light => "light",
            ThemeId::Dark => "dark",
            ThemeId::Paper => "paper",
            ThemeId::Contrast => "contrast",
            ThemeId::Synthwave => "synthwave",
            ThemeId::Sakura => "sakura",
            ThemeId::Bubblegum => "bubblegum",
            ThemeId::Arcade => "arcade",
            ThemeId::Deco => "deco",
        }
    }

    /// Human label for the switcher menu.
    pub fn label(self) -> &'static str {
        match self {
            ThemeId::Light => "Learn Light",
            ThemeId::Dark => "Learn Dark",
            ThemeId::Paper => "Paper",
            ThemeId::Contrast => "High Contrast",
            ThemeId::Synthwave => "Synthwave",
            ThemeId::Sakura => "Sakura",
            ThemeId::Bubblegum => "Bubblegum",
            ThemeId::Arcade => "Neon Arcade",
            ThemeId::Deco => "Gilded Deco",
        }
    }

    /// Parse a persisted name; unknown ⇒ `None`.
    pub fn from_name(s: &str) -> Option<ThemeId> {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Some(ThemeId::Light),
            "dark" => Some(ThemeId::Dark),
            "paper" => Some(ThemeId::Paper),
            "contrast" => Some(ThemeId::Contrast),
            "synthwave" => Some(ThemeId::Synthwave),
            "sakura" => Some(ThemeId::Sakura),
            "bubblegum" => Some(ThemeId::Bubblegum),
            "arcade" => Some(ThemeId::Arcade),
            "deco" => Some(ThemeId::Deco),
            _ => None,
        }
    }

    /// The color palette of this theme.
    pub fn palette(self) -> Palette {
        match self {
            ThemeId::Light => LIGHT,
            ThemeId::Dark => DARK,
            ThemeId::Paper => PAPER,
            ThemeId::Contrast => CONTRAST,
            ThemeId::Synthwave => SYNTHWAVE,
            ThemeId::Sakura => SAKURA,
            ThemeId::Bubblegum => BUBBLEGUM,
            ThemeId::Arcade => ARCADE,
            ThemeId::Deco => DECO,
        }
    }
}

/// Resolve a stored preference (`"system"` or a theme name) against the OS
/// light/dark setting. Unknown values fall back to Light.
pub fn resolve(ctx: &egui::Context, pref: &str) -> ThemeId {
    match ThemeId::from_name(pref) {
        Some(id) => id,
        None => match ctx.system_theme() {
            Some(egui::Theme::Dark) => ThemeId::Dark,
            _ => ThemeId::Light,
        },
    }
}

// ---------------------------------------------------------------------------
// palettes
// ---------------------------------------------------------------------------

/// Every color the app draws with, per theme. UI code reads tokens from
/// here instead of hardcoding `Color32`s (M6b: the hardcoded feedback
/// colors moved out of `app.rs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Whether the theme is dark overall (drives shadows, tints, etc.).
    pub dark: bool,
    /// App background (central panel, window).
    pub window_fill: Color32,
    /// Side panels / headers.
    pub panel_fill: Color32,
    /// Card background.
    pub card_fill: Color32,
    /// Card / window borders.
    pub card_border: Color32,
    /// Resting background of buttons, checkboxes, sliders.
    pub widget_fill: Color32,
    /// Hovered background of buttons etc.
    pub widget_hover: Color32,
    /// Normal text.
    pub text: Color32,
    /// Secondary text (`ui.weak`).
    pub weak_text: Color32,
    /// Primary accent (CTAs, selection, links).
    pub accent: Color32,
    /// Hovered/pressed accent.
    pub accent_hover: Color32,
    /// Soft accent tint (selected rows, tooltips, chip backgrounds).
    pub accent_soft: Color32,
    /// Text on top of `accent`.
    pub on_accent: Color32,
    /// Feedback: correct / near-miss / wrong.
    pub correct: Color32,
    pub near: Color32,
    pub wrong: Color32,
    /// Hyperlinks.
    pub hyperlink: Color32,
    /// Separators, table rules, code outlines.
    pub separator: Color32,
    /// Blockquote / code-block background.
    pub faint_bg: Color32,
    /// Inline-code background.
    pub code_bg: Color32,
    /// Text-edit background.
    pub text_edit_bg: Color32,
    /// Heatmap ramp: empty → low → mid → high activity.
    pub heatmap: [Color32; 4],
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const LIGHT: Palette = Palette {
    dark: false,
    window_fill: rgb(244, 241, 234),
    panel_fill: rgb(251, 250, 246),
    card_fill: rgb(255, 255, 255),
    card_border: rgb(209, 202, 186),
    widget_fill: rgb(241, 238, 229),
    widget_hover: rgb(229, 224, 210),
    text: rgb(42, 38, 32),
    weak_text: rgb(133, 125, 110),
    accent: rgb(14, 124, 107),
    accent_hover: rgb(11, 100, 85),
    accent_soft: rgb(217, 237, 231),
    on_accent: rgb(255, 255, 255),
    correct: rgb(46, 125, 50),
    near: rgb(178, 106, 0),
    wrong: rgb(192, 57, 43),
    hyperlink: rgb(14, 124, 107),
    separator: rgb(224, 218, 203),
    faint_bg: rgb(239, 236, 226),
    code_bg: rgb(236, 232, 220),
    text_edit_bg: rgb(255, 255, 255),
    heatmap: [
        rgb(233, 228, 214),
        rgb(168, 207, 196),
        rgb(87, 168, 150),
        rgb(14, 124, 107),
    ],
};

const DARK: Palette = Palette {
    dark: true,
    window_fill: rgb(28, 27, 25),
    panel_fill: rgb(36, 34, 32),
    card_fill: rgb(43, 41, 38),
    card_border: rgb(82, 77, 70),
    widget_fill: rgb(52, 48, 43),
    widget_hover: rgb(63, 58, 52),
    text: rgb(236, 231, 221),
    weak_text: rgb(156, 148, 132),
    accent: rgb(59, 191, 166),
    accent_hover: rgb(85, 207, 184),
    accent_soft: rgb(29, 59, 52),
    on_accent: rgb(16, 34, 30),
    correct: rgb(111, 207, 135),
    near: rgb(224, 164, 88),
    wrong: rgb(229, 115, 115),
    hyperlink: rgb(59, 191, 166),
    separator: rgb(60, 56, 51),
    faint_bg: rgb(38, 35, 32),
    code_bg: rgb(51, 47, 42),
    text_edit_bg: rgb(33, 31, 28),
    heatmap: [
        rgb(55, 51, 45),
        rgb(42, 93, 81),
        rgb(47, 138, 119),
        rgb(59, 191, 166),
    ],
};

const PAPER: Palette = Palette {
    dark: false,
    window_fill: rgb(240, 233, 216),
    panel_fill: rgb(247, 241, 227),
    card_fill: rgb(251, 246, 234),
    card_border: rgb(205, 192, 164),
    widget_fill: rgb(237, 228, 207),
    widget_hover: rgb(226, 214, 187),
    text: rgb(62, 54, 40),
    weak_text: rgb(139, 127, 102),
    accent: rgb(176, 86, 47),
    accent_hover: rgb(154, 75, 40),
    accent_soft: rgb(238, 220, 200),
    on_accent: rgb(255, 249, 242),
    correct: rgb(95, 127, 63),
    near: rgb(176, 125, 42),
    wrong: rgb(169, 68, 56),
    hyperlink: rgb(176, 86, 47),
    separator: rgb(222, 210, 184),
    faint_bg: rgb(235, 226, 204),
    code_bg: rgb(233, 223, 199),
    text_edit_bg: rgb(251, 246, 234),
    heatmap: [
        rgb(227, 216, 190),
        rgb(217, 168, 134),
        rgb(196, 118, 76),
        rgb(154, 75, 40),
    ],
};

const CONTRAST: Palette = Palette {
    dark: true,
    window_fill: rgb(11, 11, 11),
    panel_fill: rgb(19, 19, 19),
    card_fill: rgb(24, 24, 24),
    card_border: rgb(105, 105, 105),
    widget_fill: rgb(35, 35, 35),
    widget_hover: rgb(46, 46, 46),
    text: rgb(255, 255, 255),
    weak_text: rgb(207, 207, 207),
    accent: rgb(255, 214, 0),
    accent_hover: rgb(255, 226, 77),
    accent_soft: rgb(58, 50, 16),
    on_accent: rgb(23, 19, 0),
    correct: rgb(105, 240, 174),
    near: rgb(255, 213, 79),
    wrong: rgb(255, 138, 128),
    hyperlink: rgb(255, 214, 0),
    separator: rgb(74, 74, 74),
    faint_bg: rgb(30, 30, 30),
    code_bg: rgb(36, 36, 36),
    text_edit_bg: rgb(0, 0, 0),
    heatmap: [
        rgb(42, 42, 42),
        rgb(122, 106, 0),
        rgb(199, 168, 0),
        rgb(255, 214, 0),
    ],
};

/// Deep violet night, hot magenta + cyan neon — Synthwave.
const SYNTHWAVE: Palette = Palette {
    dark: true,
    window_fill: rgb(24, 16, 48),
    panel_fill: rgb(33, 22, 60),
    card_fill: rgb(41, 28, 74),
    card_border: rgb(92, 70, 140),
    widget_fill: rgb(52, 36, 90),
    widget_hover: rgb(66, 47, 110),
    text: rgb(234, 228, 250),
    weak_text: rgb(163, 150, 196),
    accent: rgb(255, 79, 180),
    accent_hover: rgb(255, 122, 199),
    accent_soft: rgb(66, 24, 58),
    on_accent: rgb(30, 12, 40),
    correct: rgb(94, 222, 148),
    near: rgb(255, 159, 84),
    wrong: rgb(255, 89, 110),
    hyperlink: rgb(45, 226, 230),
    separator: rgb(66, 48, 102),
    faint_bg: rgb(34, 23, 62),
    code_bg: rgb(52, 36, 88),
    text_edit_bg: rgb(20, 13, 40),
    heatmap: [
        rgb(40, 28, 70),
        rgb(90, 40, 120),
        rgb(170, 60, 150),
        rgb(255, 79, 180),
    ],
};

/// Blush-cream paper, deep rose accent — soft sakura pink.
const SAKURA: Palette = Palette {
    dark: false,
    window_fill: rgb(248, 240, 243),
    panel_fill: rgb(252, 246, 249),
    card_fill: rgb(255, 250, 252),
    card_border: rgb(219, 193, 204),
    widget_fill: rgb(247, 234, 239),
    widget_hover: rgb(239, 220, 228),
    text: rgb(66, 42, 56),
    weak_text: rgb(148, 120, 134),
    accent: rgb(178, 54, 94),
    accent_hover: rgb(150, 40, 76),
    accent_soft: rgb(246, 214, 226),
    on_accent: rgb(255, 249, 251),
    correct: rgb(95, 127, 63),
    near: rgb(176, 125, 42),
    wrong: rgb(179, 55, 69),
    hyperlink: rgb(178, 54, 94),
    separator: rgb(234, 214, 222),
    faint_bg: rgb(244, 231, 237),
    code_bg: rgb(242, 227, 233),
    text_edit_bg: rgb(255, 250, 252),
    heatmap: [
        rgb(240, 219, 228),
        rgb(226, 150, 178),
        rgb(203, 96, 138),
        rgb(178, 54, 94),
    ],
};

/// Candy-pink surfaces, deep magenta accent — bold bubblegum.
const BUBBLEGUM: Palette = Palette {
    dark: false,
    window_fill: rgb(253, 222, 234),
    panel_fill: rgb(255, 235, 243),
    card_fill: rgb(255, 242, 247),
    card_border: rgb(241, 187, 209),
    widget_fill: rgb(252, 214, 230),
    widget_hover: rgb(247, 196, 218),
    text: rgb(74, 20, 54),
    weak_text: rgb(163, 110, 138),
    accent: rgb(199, 21, 99),
    accent_hover: rgb(168, 10, 82),
    accent_soft: rgb(255, 205, 225),
    on_accent: rgb(255, 255, 255),
    correct: rgb(43, 138, 62),
    near: rgb(191, 105, 0),
    wrong: rgb(200, 30, 60),
    hyperlink: rgb(199, 21, 99),
    separator: rgb(241, 190, 212),
    faint_bg: rgb(252, 220, 233),
    code_bg: rgb(251, 213, 230),
    text_edit_bg: rgb(255, 245, 249),
    heatmap: [
        rgb(252, 214, 231),
        rgb(247, 150, 190),
        rgb(230, 80, 145),
        rgb(199, 21, 99),
    ],
};

/// Near-black cabinet, electric green + purple links — Neon Arcade.
const ARCADE: Palette = Palette {
    dark: true,
    window_fill: rgb(10, 12, 10),
    panel_fill: rgb(16, 19, 16),
    card_fill: rgb(22, 26, 22),
    card_border: rgb(70, 82, 70),
    widget_fill: rgb(30, 36, 30),
    widget_hover: rgb(42, 50, 42),
    text: rgb(228, 240, 228),
    weak_text: rgb(140, 158, 140),
    accent: rgb(57, 255, 120),
    accent_hover: rgb(120, 255, 160),
    accent_soft: rgb(16, 48, 28),
    on_accent: rgb(6, 24, 12),
    correct: rgb(105, 240, 140),
    near: rgb(255, 214, 64),
    wrong: rgb(255, 92, 124),
    hyperlink: rgb(178, 110, 255),
    separator: rgb(48, 56, 48),
    faint_bg: rgb(18, 22, 18),
    code_bg: rgb(28, 34, 28),
    text_edit_bg: rgb(6, 8, 6),
    heatmap: [
        rgb(28, 34, 28),
        rgb(30, 110, 60),
        rgb(40, 190, 90),
        rgb(57, 255, 120),
    ],
};

/// Espresso-green surfaces, antique gold accent — Gilded Deco.
const DECO: Palette = Palette {
    dark: true,
    window_fill: rgb(20, 24, 21),
    panel_fill: rgb(28, 33, 29),
    card_fill: rgb(35, 41, 36),
    card_border: rgb(84, 94, 80),
    widget_fill: rgb(46, 54, 46),
    widget_hover: rgb(58, 68, 58),
    text: rgb(240, 234, 218),
    weak_text: rgb(170, 168, 148),
    accent: rgb(212, 175, 88),
    accent_hover: rgb(232, 197, 110),
    accent_soft: rgb(58, 52, 28),
    on_accent: rgb(30, 26, 16),
    correct: rgb(150, 196, 120),
    near: rgb(216, 150, 70),
    wrong: rgb(216, 96, 84),
    hyperlink: rgb(212, 175, 88),
    separator: rgb(62, 70, 60),
    faint_bg: rgb(26, 31, 27),
    code_bg: rgb(42, 49, 43),
    text_edit_bg: rgb(14, 17, 14),
    heatmap: [
        rgb(48, 50, 38),
        rgb(110, 92, 44),
        rgb(170, 140, 64),
        rgb(212, 175, 88),
    ],
};

// ---------------------------------------------------------------------------
// builders (pure)
// ---------------------------------------------------------------------------

/// `Visuals` for a palette: colors, widget states, corners, shadows.
pub fn visuals(p: &Palette) -> Visuals {
    let mut v = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.dark_mode = p.dark;

    // Surfaces.
    v.window_fill = p.window_fill;
    v.window_stroke = Stroke::NONE;
    v.panel_fill = p.panel_fill;
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    let shadow_alpha = if p.dark { 90 } else { 40 };
    v.window_shadow = Shadow {
        offset: [0, 3],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(shadow_alpha),
    };
    v.popup_shadow = v.window_shadow;

    // Text.
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.weak_text_color = Some(p.weak_text);
    v.weak_text_alpha = 1.0;
    v.hyperlink_color = p.hyperlink;
    v.warn_fg_color = p.near;
    v.error_fg_color = p.wrong;

    // Non-interactive widgets (window-ish fills, separators).
    v.widgets.noninteractive.bg_fill = p.card_fill;
    v.widgets.noninteractive.weak_bg_fill = p.card_fill;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.separator);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    // Buttons & co: resting → hover → pressed (accent). A hairline border
    // keeps radio/checkbox rings visible against light cards.
    let control_border = mix(p.card_border, p.text, 0.22);
    for (visuals, fill) in [
        (&mut v.widgets.inactive, p.widget_fill),
        (&mut v.widgets.hovered, p.widget_hover),
        (&mut v.widgets.open, p.widget_hover),
    ] {
        visuals.bg_fill = fill;
        visuals.weak_bg_fill = fill;
        visuals.fg_stroke = Stroke::new(1.0, p.text);
        visuals.bg_stroke = Stroke::new(1.0, control_border);
        visuals.corner_radius = CornerRadius::same(8);
    }
    v.widgets.active.bg_fill = p.accent;
    v.widgets.active.weak_bg_fill = p.accent;
    v.widgets.active.fg_stroke = Stroke::new(1.0, p.on_accent);
    v.widgets.active.bg_stroke = Stroke::NONE;
    v.widgets.active.corner_radius = CornerRadius::same(8);

    // Selection & text editing. egui 0.38 reads `selection.stroke` as the
    // foreground of *selected* `selectable_label`s (theme switcher, match
    // dropdown) and as the color of mouse-selected text — `Stroke::NONE`
    // (transparent) would render both invisible, so keep the theme's text
    // color, which reads on `accent_soft` in every palette.
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.text);
    v.text_edit_bg_color = Some(p.text_edit_bg);
    v.extreme_bg_color = p.text_edit_bg;
    v.text_cursor.stroke = Stroke::new(2.0, p.accent);

    // Code & quotes.
    v.faint_bg_color = p.faint_bg;
    v.code.bg_color = p.code_bg;
    v.code.stroke = Stroke::NONE;
    v.code.corner_radius = CornerRadius::same(6);
    v.code.margin = Margin::same(4);

    // Tables & grids: striped, no heavy rules.
    v.grid.striped = true;
    v.grid.stripe_fill = Some(p.faint_bg);
    v.table.striped = true;
    v.table.stripe_fill = Some(p.faint_bg);
    v.table.header_fill = p.faint_bg;
    v.table.hovered_row_fill = Some(p.widget_fill);
    v.table.selected_row_fill = Some(p.accent_soft);
    v.table.outer_stroke = Stroke::NONE;
    v.table.header_stroke = Stroke::new(1.0, p.separator);
    v.table.row_stroke = Stroke::NONE;
    v.table.column_stroke = Stroke::NONE;
    v.table.corner_radius = CornerRadius::same(8);

    // Modern widget chrome. Buttons keep their frame: with `button_frame =
    // false` egui paints an empty frame in *every* state, which hides the
    // hover/press fills configured above (buttons looked dead on hover and
    // vanished on press).
    v.button_frame = true;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v
}

/// `Style` for a palette: spacing, rounding, text styles (bundled fonts).
pub fn style(p: &Palette) -> Style {
    let _ = p; // geometry is theme-independent; palettes differ in color only.
    let mut s = Style::default();

    let spacing = &mut s.spacing;
    spacing.item_spacing = vec2(10.0, 7.0);
    spacing.button_padding = vec2(13.0, 6.5);
    spacing.interact_size.y = 30.0;
    spacing.indent = 18.0;
    spacing.window_margin = Margin::same(14);
    spacing.menu_margin = Margin::same(8);
    spacing.extra_text_line_spacing = 2.0;

    let semibold = FontFamily::Name(SEMIBOLD_FAMILY.into());
    let mut text_styles: BTreeMap<TextStyle, FontId> = BTreeMap::new();
    text_styles.insert(TextStyle::Heading, FontId::new(19.0, semibold.clone()));
    text_styles.insert(TextStyle::Body, FontId::new(14.5, FontFamily::Proportional));
    text_styles.insert(
        TextStyle::Button,
        FontId::new(14.5, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Small,
        FontId::new(12.0, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Monospace,
        FontId::new(13.5, FontFamily::Monospace),
    );
    s.text_styles = text_styles;
    s
}

/// The bundled font stack: IBM Plex Sans (proportional) + IBM Plex Sans
/// SemiBold (headings) + JetBrains Mono (code) + Phosphor icons, with
/// egui's defaults kept as fallbacks.
pub fn font_definitions() -> FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |name: &str, bytes: &'static [u8]| {
        fonts
            .font_data
            .insert(name.to_owned(), FontData::from_static(bytes).into());
    };
    add(
        "ibm-plex",
        include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    );
    add(
        SEMIBOLD_FAMILY,
        include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    );
    add(
        "jetbrains-mono",
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    );

    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "ibm-plex".to_owned());
    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    mono.insert(0, "jetbrains-mono".to_owned());
    fonts
        .families
        .entry(FontFamily::Name(SEMIBOLD_FAMILY.into()))
        .or_default()
        .push(SEMIBOLD_FAMILY.to_owned());

    // Phosphor icons go *after* the text font in the proportional chain, so
    // glyphs the sans lacks fall through to the icon font.
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    fonts
}

/// Install fonts + apply a theme to `ctx` — the single entry point the app
/// calls at startup and on every theme switch.
///
/// egui 0.38 keeps per-theme `Style`s (dark/light slots); we fill **both**
/// slots with the palette's style (visuals included) and pin the active
/// theme, so popups/menus match whichever slot the preference resolves to.
pub fn apply(ctx: &egui::Context, id: ThemeId) {
    let p = id.palette();
    ctx.set_fonts(font_definitions());
    let mut s = style(&p);
    s.visuals = visuals(&p);
    let style = std::sync::Arc::new(s);
    ctx.set_style_of(egui::Theme::Dark, std::sync::Arc::clone(&style));
    ctx.set_style_of(egui::Theme::Light, std::sync::Arc::clone(&style));
    ctx.set_theme(if p.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    ctx.set_global_style(style);
}

/// A large heading in the semibold family (the app's visual hierarchy uses
/// these instead of `ui.heading` everywhere it matters).
pub(crate) fn title_ui(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .size(24.0)
            .family(FontFamily::Name(SEMIBOLD_FAMILY.into())),
    );
}

/// A message label that may contain inline `code` spans (backtick pairs).
///
/// egui 0.38's [`RichText`] does no markdown parsing, so backticks would
/// otherwise render as literal glyphs (the settings export banner's path
/// used to show stray ticks around it). Prose keeps the body font and
/// [`Palette::text`] color; backtick-delimited spans switch to the
/// monospace font on the theme's code background (see [`Palette::code_bg`],
/// applied via [`RichText::code`]'s `visuals.code` styling).
pub(crate) fn message_with_code(
    text: &str,
    p: &Palette,
    style: &Style,
    valign: Align,
) -> WidgetText {
    code_spans(text, p, style, valign, false)
}

/// Like [`message_with_code`], but every span is `.strong()` — for dialog
/// titles that carry inline code.
pub(crate) fn code_spans(
    text: &str,
    p: &Palette,
    style: &Style,
    valign: Align,
    strong: bool,
) -> WidgetText {
    let mut job = LayoutJob::default();
    let mut in_code = false;
    for part in text.split('`') {
        if part.is_empty() {
            continue;
        }
        let span = if in_code {
            RichText::new(part).color(p.text).code()
        } else {
            RichText::new(part).color(p.text)
        };
        let span = if strong { span.strong() } else { span };
        span.append_to(&mut job, style, FontSelection::Default, valign);
        in_code = !in_code;
    }
    WidgetText::from(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance (sRGB).
    fn luminance(c: Color32) -> f32 {
        let lin = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (hi, lo) = (
            luminance(a).max(luminance(b)),
            luminance(a).min(luminance(b)),
        );
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn theme_ids_round_trip_and_default_to_light() {
        for id in ThemeId::ALL {
            assert_eq!(ThemeId::from_name(id.name()), Some(id));
            assert!(!id.label().is_empty());
        }
        assert_eq!(ThemeId::from_name("nope"), None);
        assert_eq!(ThemeId::default(), ThemeId::Light);
    }

    #[test]
    fn message_with_code_splits_backtick_spans_into_code_sections() {
        let p = ThemeId::Light.palette();
        let mut style = style(&p);
        style.visuals = visuals(&p); // `code` spans read `visuals.code`
        let job = message_with_code("Exported to `data/snapshot.json`.", &p, &style, Align::Min)
            .into_layout_job(&style, FontSelection::Default, Align::Min);

        // Prose / code / prose — the backticks themselves are consumed.
        let texts: Vec<String> = job
            .sections
            .iter()
            .map(|s| job.text[s.byte_range.start.0..s.byte_range.end.0].to_owned())
            .collect();
        assert_eq!(texts, ["Exported to ", "data/snapshot.json", "."]);
        assert_eq!(
            job.sections[0].format.font_id.family,
            FontFamily::Proportional
        );
        assert_eq!(job.sections[1].format.font_id.family, FontFamily::Monospace);
        // The code span uses the theme's inline-code background.
        assert_eq!(job.sections[1].format.background, p.code_bg);

        // A message without backticks stays a single prose section.
        let plain = message_with_code("Saved — nothing to code here.", &p, &style, Align::Min)
            .into_layout_job(&style, FontSelection::Default, Align::Min);
        assert_eq!(plain.sections.len(), 1);
        assert_eq!(
            plain.sections[0].format.font_id.family,
            FontFamily::Proportional
        );
        assert_eq!(plain.sections[0].format.background, Color32::TRANSPARENT);
    }

    #[test]
    fn every_theme_is_readable() {
        for id in ThemeId::ALL {
            let p = id.palette();
            let ctx = format!("{id:?}");
            assert!(contrast(p.text, p.card_fill) >= 6.0, "{ctx}: text on card");
            assert!(
                contrast(p.text, p.window_fill) >= 6.0,
                "{ctx}: text on window"
            );
            assert!(
                contrast(p.weak_text, p.card_fill) >= 3.0,
                "{ctx}: weak text"
            );
            assert!(
                contrast(p.on_accent, p.accent) >= 4.0,
                "{ctx}: text on accent"
            );
            assert!(
                contrast(p.accent, p.card_fill) >= 2.2,
                "{ctx}: accent visible on card"
            );
            assert!(
                contrast(p.accent, p.window_fill) >= 2.2,
                "{ctx}: accent on window"
            );
            // Heatmap ramp must be monotone-ish in luminance (empty ⇒ high).
            assert!(
                (luminance(p.heatmap[0]) > luminance(p.heatmap[3])) != p.dark,
                "{id:?}: heatmap direction"
            );
        }
    }

    #[test]
    fn apply_sets_visuals_and_style_headless() {
        let ctx = egui::Context::default();
        apply(&ctx, ThemeId::Dark);
        let style = ctx.global_style();
        assert!(style.visuals.dark_mode);
        assert_eq!(style.visuals.window_fill, DARK.window_fill);
        assert_eq!(style.visuals.widgets.active.weak_bg_fill, DARK.accent);

        apply(&ctx, ThemeId::Light);
        let style = ctx.global_style();
        assert!(!style.visuals.dark_mode);
        assert_eq!(style.visuals.window_fill, LIGHT.window_fill);

        // Spacing/text styles come from the builder.
        assert_eq!(style.spacing.item_spacing, vec2(10.0, 7.0));
        assert!(style.text_styles.contains_key(&TextStyle::Heading));
    }

    #[test]
    fn resolve_follows_system_for_unknown_prefs() {
        let ctx = egui::Context::default();
        assert_eq!(resolve(&ctx, "paper"), ThemeId::Paper);
        assert_eq!(resolve(&ctx, "contrast"), ThemeId::Contrast);
        // "system"/garbage ⇒ a concrete theme (OS-dependent, never panics).
        let id = resolve(&ctx, SYSTEM);
        assert!(ThemeId::ALL.contains(&id));
    }

    #[test]
    fn bundled_fonts_are_registered() {
        let fonts = font_definitions();
        let prop = &fonts.families[&FontFamily::Proportional];
        assert_eq!(prop[0], "ibm-plex");
        assert!(
            prop.contains(&"phosphor".to_owned()),
            "icon fallback registered"
        );
        assert_eq!(fonts.families[&FontFamily::Monospace][0], "jetbrains-mono");
        assert!(fonts.font_data.contains_key(SEMIBOLD_FAMILY));
        assert!(
            fonts
                .families
                .contains_key(&FontFamily::Name(SEMIBOLD_FAMILY.into()))
        );
    }
}
