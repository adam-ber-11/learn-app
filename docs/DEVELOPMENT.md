# Development environment

Local-environment facts for working on this repo — toolchain quirks, dev
servers, browser caveats. Project facts live elsewhere (see the docs map in
`AGENTS.md`); this file is the "how do I actually run things on this
machine" companion.

## Web build toolchain (Trunk)

No server process is checked in — start one when you need to look at the
web build:

```sh
cd crates/learn-web && trunk serve --port 8090   # dev build, hot reload
```

- **Start preview servers with a 10-minute timeout** (e.g. the shell
  tool's `timeout`) so a stalled server never hangs the session forever —
  restart it when you need it again.
- `trunk` lives in `~/.local/bin` (installed from a GitHub release); it
  fetches `wasm-bindgen`/`wasm-opt` into `~/.cache/trunk` on first use.
- The wasm C build (rusqlite's SQLite) needs **clang**: on this machine
  `sudo zypper install clang`, or point cargo at an extracted toolchain:
  `CC_wasm32_unknown_unknown=<dir>/usr/bin/clang-23
  LD_LIBRARY_PATH=<dir>/usr/lib64`.
- Release bundle for the deploy: `trunk build --release` → `dist/`.

## Pages-style check (the deployed base path)

GitHub Pages serves the bundle under `/learn-app/`. To reproduce that
locally, serve a directory holding `learn-app/` — a copy of `dist/`:

- Standing server: `python3 -m http.server 8092 --bind 127.0.0.1` with cwd
  `/tmp/pages-test`, serving `/tmp/pages-test/learn-app/` — start it with
  the same 10-minute timeout and restart it if it is down. Then open
  `http://127.0.0.1:8092/learn-app/`.
- **Reload the preview when you finish web-affecting changes:** rebuild the
  release bundle (`trunk build --release` in `crates/learn-web`) and
  replace the copy:

  ```sh
  rm -rf /tmp/pages-test/learn-app && mkdir -p /tmp/pages-test/learn-app
  cp -r dist/. /tmp/pages-test/learn-app/
  ```

- The first visit shows the **entry dialog** (info note, the pending wasm
  size, Continue, hide toggle) before the app starts; its palette follows
  the app's theme pref (`learn_app.theme.v1`, mirrored by the storage
  layer). `?selftest=1` skips it, and the toggle's `learn_app.entry.v1`
  key hides it on later visits.

## Browser quirks when verifying

- The in-app Chromium has **no WebGL** (blank canvas; page logic still
  runs).
- Headless Firefox stalls on fetch body reads under `--virtual-time-budget`.
- For real pixels use the author's browser or the native render baselines
  (DECISIONS "Snapshot baselines"); `?selftest=1` runs the storage
  round-trip in the browser and paints its verdict on the page.