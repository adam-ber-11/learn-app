# egui_commonmark_backend (vendored fork, 0.27.0)

A copy of upstream
[`egui_commonmark_backend` 0.27.0](https://crates.io/crates/egui_commonmark_backend)
with two local fixes, pulled in through `[patch.crates-io]` in the workspace
root (upstream has no release carrying them — 0.27.0 is the newest):

1. **List markers sit on the text's optical line.** Upstream centres the
   bullet / hollow bullet on the *row's* geometric centre
   (`allocate_exact_size(…, text_style_height)`); the row carries the font's
   descent space, which no glyph reaches, so every marker floated above the
   text it stands beside (worst next to inline-code chips, which stretch the
   row further). `marker_center_y` places it on the middle of the line's
   **ink band** instead — an x-height glyph plus a descender glyph probed
   through the body font — and drops it a fixed fraction of the row height
   (`MARKER_NUDGE`): the eye anchors a bullet against the line's lower
   half, and a row-height fraction keeps the drop proportional at every
   font size and window scale.
2. **The code block's copy button carries a real glyph.** Upstream paints the
   literals `"🗐"` / `"✔"`, neither of which exists in the app's bundled font
   stack (the copy button rendered as a tofu box). The fork draws
   `egui_phosphor`'s `COPY` / `CHECK` instead.

Everything else is upstream, byte for byte. When upgrading: re-copy
`src/` from the new crate release and re-apply the two fixes (search for
`marker_center_y` and `COPY` in `src/elements.rs`).