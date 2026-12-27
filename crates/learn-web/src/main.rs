//! `learn` in the browser: the WebAssembly entry point.
//!
//! Trunk serves `index.html` (see `Trunk.toml`); the canvas hosts the
//! same egui app the desktop build runs ([`learn_gui::app::LearnApp`]).
//! [`storage`] keeps the database image and the uploaded course files in
//! the browser across reloads; the Courses tab's uploads and the
//! Settings exports/imports go through the shared async dialog layer
//! (`learn_gui::dialogs`).
//!
//! Deployment: `.github/workflows/pages.yml` builds this crate with
//! Trunk on `v*` tags and publishes the result to GitHub Pages.
//!
//! The crate is wasm-only — the native workspace build sees an empty
//! `main` (every item below is `cfg(target_arch = "wasm32")`).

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

#[cfg(target_arch = "wasm32")]
fn main() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use js_sys::Array;
    use learn_core::loader;
    use learn_gui::app::LearnApp;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    let window = web_sys::window().expect("a browser window");
    let document = window.document().expect("a document");
    let canvas = document
        .get_element_by_id("learn_canvas")
        .expect("the #learn_canvas element (index.html)")
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .expect("#learn_canvas is a canvas");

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
        return;
    }

    // 3. "Reset web data" (Settings → Data): clear storage, reload.
    let reset_store = Rc::clone(&store);
    let reset_window = window.clone();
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

    // 5. Run the app on the canvas.
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = runner
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(move |_cc| Ok(Box::new(app))),
            )
            .await
        {
            web_sys::console::error_1(&e);
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    // The native workspace build: nothing to do (Trunk only builds the
    // wasm target).
}
