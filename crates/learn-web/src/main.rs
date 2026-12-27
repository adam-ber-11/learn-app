//! `learn` in the browser: the WebAssembly entry point.
//!
//! Trunk serves `index.html` (see `Trunk.toml`); the canvas hosts the
//! same egui app the desktop build runs ([`learn_gui::app::LearnApp`]).
//! [`storage`] keeps the database image and the uploaded course files in
//! the browser across reloads; the Courses tab's uploads and the
//! Settings exports/imports go through the shared async dialog layer
//! (`learn_gui::dialogs`).
//!
//! The page shows an **entry dialog** before the app starts (index.html):
//! what the app is, the pending wasm download size, a Continue button and
//! a "don't show this on future visits" toggle. The dialog paints with
//! the app's own theme — [`storage`] mirrors the persisted theme pref
//! into a plain `localStorage` key the page can read before any Rust
//! runs — and [`entry_gate`] holds the app start until Continue is
//! pressed (or the dialog is skipped).
//!
//! Deployment: `.github/workflows/pages.yml` builds this crate with
//! Trunk on `v*` tags and publishes the result to GitHub Pages.
//!
//! The crate is wasm-only — the native workspace build sees an empty
//! `main` (every item below is `cfg(target_arch = "wasm32")`), except the
//! host test gate that pins the entry dialog's CSS to the theme palettes.

#[cfg(target_arch = "wasm32")]
mod storage;

/// The emulated-FS root: the browser has no disk, so the database and the
/// course files live under these paths for the session — [`storage`]
/// persists what matters to `localStorage`.
#[cfg(target_arch = "wasm32")]
fn db_path() -> std::path::PathBuf {
    std::path::PathBuf::from("learn_app.db")
}
#[cfg(target_arch = "wasm32")]
fn courses_dir() -> std::path::PathBuf {
    std::path::PathBuf::from("courses")
}

/// The entry dialog's gate (index.html): a promise the page resolves when
/// the user presses Continue — or at once when the dialog is skipped (the
/// "don't show again" flag, or the `?selftest=1` check). `None`/not a
/// promise ⇒ the page has no dialog; start at once.
#[cfg(target_arch = "wasm32")]
fn entry_gate(window: &web_sys::Window) -> js_sys::Promise {
    use js_sys::Promise;
    use wasm_bindgen::{JsCast, JsValue};

    let immediate = Promise::resolve(&JsValue::NULL);
    let Some(obj) = window.get("learnEntryGate") else {
        return immediate;
    };
    obj.dyn_into::<Promise>().unwrap_or(immediate)
}

/// Tell the page the app is starting: the entry dialog's
/// `learnEntryFinish` steps aside (index.html). A missing hook simply
/// means there was no dialog to hide.
#[cfg(target_arch = "wasm32")]
fn entry_finish(window: &web_sys::Window) {
    use wasm_bindgen::JsCast;

    if let Some(obj) = window.get("learnEntryFinish")
        && let Ok(f) = obj.dyn_into::<js_sys::Function>()
    {
        let _ = f.call0(&wasm_bindgen::JsValue::NULL);
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use js_sys::Array;
    use learn_core::loader;
    use learn_gui::app::LearnApp;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen_futures::JsFuture;

    let window = web_sys::window().expect("a browser window");
    let document = window.document().expect("a document");
    let canvas = document
        .get_element_by_id("learn_canvas")
        .expect("the #learn_canvas element (index.html)")
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .expect("#learn_canvas is a canvas");

    // 0. The entry dialog gates the start: the app builds (steps 1–5)
    //    only once the page's `learnEntryGate` resolves — Continue
    //    pressed, or the dialog skipped — so the dialog never covers a
    //    running app. The wasm itself downloads while the dialog is up;
    //    main runs once it is instantiated, and the gate decides when
    //    the app takes over.
    let gate = entry_gate(&window);
    let reset_window = window.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let _ = JsFuture::from(gate).await;

        // 1. Restore browser storage into the emulated FS *before* the app
        //    opens its database — the saved image must pre-exist the first
        //    connection (which would otherwise create an empty file).
        let db_path = db_path();
        let courses_dir = courses_dir();
        let store = Rc::new(RefCell::new(storage::WebStorage::new(
            db_path.clone(),
            courses_dir.clone(),
        )));
        store.borrow_mut().materialize();

        // 2. Load the materialized course files and build the app.
        let courses = loader::load_dir(&courses_dir).unwrap_or_default();
        let mut app = LearnApp::new(courses, db_path, courses_dir);

        // `?selftest=1`: run the storage round-trip (persist → clear →
        // materialize → re-open, then restore the saved keys) in this engine
        // and paint the verdict — no canvas needed, so the headless render
        // check can read it off a screenshot.
        let selftest = window
            .location()
            .search()
            .map(|s| s.contains("selftest"))
            .unwrap_or(false);
        if selftest {
            let verdict = store.borrow_mut().selftest(&mut app);
            let document = window.document().expect("a document");
            let pre = document.create_element("pre").expect("a <pre>");
            pre.set_attribute(
                "style",
                "position:fixed;inset:0;margin:0;padding:8px;font:14px monospace",
            )
            .ok();
            let text = match verdict {
                Ok(text) => text,
                Err(e) => format!("selftest: FAILED — {e}"),
            };
            pre.append_child(&document.create_text_node(&text)).ok();
            document.body().expect("a body").append_child(&pre).ok();
            entry_finish(&window);
            return;
        }

        // 3. "Reset web data" (Settings → Data): clear storage, reload.
        let reset_store = Rc::clone(&store);
        app.web_data_reset = Some(Rc::new(move || {
            reset_store.borrow().clear();
            let _ = reset_window.location().reload();
        }));

        // 4. Persistence: a 2 s timer + a `pagehide` flush. Both closures
        //    capture clones of the runner (cheap) and the shared storage;
        //    the storage layer is synchronous, so the flush is one call.
        let runner = eframe::WebRunner::new();
        let persist = |runner: &eframe::WebRunner, store: &Rc<RefCell<storage::WebStorage>>| {
            let runner = runner.clone();
            let store = Rc::clone(store);
            Closure::wrap(Box::new(move || {
                if let Some(mut app) = runner.app_mut::<LearnApp>() {
                    store.borrow_mut().persist(&mut app);
                }
            }) as Box<dyn FnMut()>)
        };
        let tick = persist(&runner, &store);
        let _ = window.set_interval_with_callback_and_timeout_and_arguments(
            tick.as_ref().unchecked_ref(),
            2_000,
            &Array::new(),
        );
        tick.forget(); // lives as long as the page
        let hide = persist(&runner, &store);
        let _ = window.add_event_listener_with_callback("pagehide", hide.as_ref().unchecked_ref());
        hide.forget();

        // 5. Run the app on the canvas — and hand the page back to it:
        //    the entry dialog (if it was shown) fades out now that the
        //    app owns the canvas.
        let started = runner
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(move |_cc| Ok(Box::new(app))),
            )
            .await;
        entry_finish(&window);
        if let Err(e) = started {
            web_sys::console::error_1(&e);
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    // The native workspace build: nothing to do (Trunk only builds the
    // wasm target).
}

/// Host test gate: the entry dialog's CSS (index.html) must mirror the
/// app's theme palettes — a palette change that forgets the dialog fails
/// here instead of showing up in the browser.
#[cfg(test)]
mod tests {
    use eframe::egui::Color32;
    use learn_gui::theme::{Palette, ThemeId};

    /// The dialog's CSS variables, in declaration order — each pairs a
    /// css name (carrying its trailing colon, so `--entry-accent:` never
    /// matches `--entry-accent-hover:`) with the palette token it must
    /// mirror.
    macro_rules! entry_tokens {
        ($block:expr, $palette:expr, $what:expr $(, $name:literal => $field:ident)*) => {
            $(
                assert_eq!(
                    css_var($block, $name).to_ascii_lowercase(),
                    hex($palette.$field),
                    "{}: {} must match the palette token",
                    $what,
                    $name
                );
            )*
        };
    }

    fn index_html() -> String {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/index.html"))
            .expect("index.html next to the manifest")
    }

    /// The `{ … }` body of the first block starting at `selector`.
    fn css_block<'a>(html: &'a str, selector: &str) -> &'a str {
        let start = html
            .find(selector)
            .unwrap_or_else(|| panic!("no `{selector}` block in index.html"));
        let rest = &html[start..];
        let end = rest
            .find('}')
            .unwrap_or_else(|| panic!("`{selector}` block never closes"));
        &rest[..end]
    }

    /// The value of a `--name: value;` declaration (`name` carries the
    /// trailing colon, so `--entry-accent:` never matches
    /// `--entry-accent-hover:`).
    fn css_var<'a>(block: &'a str, name: &str) -> &'a str {
        let at = block
            .find(name)
            .unwrap_or_else(|| panic!("`{name}` missing from the block"));
        let rest = &block[at + name.len()..];
        let end = rest.find(';').unwrap_or(rest.len());
        rest[..end].trim()
    }

    fn hex(c: Color32) -> String {
        format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
    }

    fn check_block(block: &str, palette: &Palette, what: &str) {
        entry_tokens!(
            block,
            palette,
            what,
            "--entry-bg:" => window_fill,
            "--entry-card:" => card_fill,
            "--entry-border:" => card_border,
            "--entry-text:" => text,
            "--entry-weak:" => weak_text,
            "--entry-accent:" => accent,
            "--entry-accent-hover:" => accent_hover,
            "--entry-on-accent:" => on_accent,
            "--entry-soft:" => accent_soft
        );
    }

    /// Every theme's `data-theme` block carries the palette's colors, and
    /// the `:root` defaults are the Learn Light palette (the pre-JS /
    /// no-JS fallback).
    #[test]
    fn entry_dialog_css_matches_every_theme_palette() {
        let html = index_html();
        check_block(
            css_block(&html, ":root {"),
            &ThemeId::default().palette(),
            ":root",
        );
        for id in ThemeId::ALL {
            let block = css_block(&html, &format!("html[data-theme=\"{}\"] {{", id.name()));
            check_block(block, &id.palette(), id.name());
        }
    }

    /// The dialog's theme key is the one the storage layer mirrors the
    /// pref into — a rename on either side fails here, not on the page.
    #[test]
    fn entry_dialog_reads_the_storage_layer_theme_key() {
        let html = index_html();
        let storage =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/storage.rs"))
                .expect("storage.rs next to the manifest");
        let key = storage
            .lines()
            .find_map(|l| {
                l.trim()
                    .strip_prefix("const THEME_KEY: &str = \"")
                    .and_then(|r| r.strip_suffix("\";"))
            })
            .expect("THEME_KEY in storage.rs");
        assert!(
            html.contains(&format!("\"{key}\"")),
            "index.html never reads {key}"
        );
        assert!(html.contains("learn_app.entry.v1"), "the hide-flag key");
    }
}
