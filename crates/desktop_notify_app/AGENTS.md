# Tauri desktop shell

Inherit the root rules, including **two-space Rust indentation**. This crate owns
the native tray, window lifecycle, service connection, and terminal focus. The
frontend lives in `../../ui/` and has its own rules.

## Architecture and libraries

- Use Tauri 2 for the shell, reqwest for local HTTP, Tokio/Tauri async tasks for
  polling, and `notify-types` for notifications. Respect the exact Tauri and
  tauri-build pins in `Cargo.toml`.
- Keep native macOS work in the existing objc2/AppKit integration and fixed
  `src/focus/*.applescript` adapters, guarded by macOS cfgs.
- The app is a stateless client of the HTTP API: it keeps only the last poll
  and transient UI state, never task state of its own.
- Rust owns HTTP requests. JavaScript uses Tauri commands and the
  `notification-state` event. Preserve the narrow capabilities and CSP in the
  Tauri configuration when adding a command or UI feature.
- `model.rs` holds pure visibility decisions that can be tested without a GUI.
  Keep blocking focus helpers on `spawn_blocking`, outside mutex guards.

## Window and connection behavior

- New/replaced notification IDs in an alerting state show the window, but only
  while the service's `auto_focus` (read from `/sound`) is on; off, neither polls
  nor `window_ready` show or focus it (`model::with_auto_focus`). A row
  becoming `working` or quiet does not. Unchanged, reordered, or silenced
  rows preserve visibility; removing one row must not hide other rows. Removing
  the final row hides the window, except after the app's own Clear all
  (`keep_open_when_emptied`, consumed by the next connected empty poll). A user-hidden alert stays hidden until a new
  ID arrives or the tray is recalled.
- Preserve the `window_ready` handshake so startup alerts appear after the UI
  has subscribed and rendered. Do not show an uninitialized webview.
- Closing/minimizing and Escape hide to tray (the header × also stops sound). Only Quit exits. Focus leaves the
  notification window available for later Clear actions. Focus acknowledges
  only its own row (stopping its sound) concurrently with the native focus.
- Preserve the macOS accessory app, always-on-top/all-Spaces behavior, full-screen
  auxiliary behavior, tray recall, and the tray bell's alert animation.
- Poll `/notifications` (currently every 400 ms), retain the last snapshot on
  connection failure, and reconnect without exiting or discarding rows. Report
  `/desktop/status` heartbeats, visibility, PID, and displayed IDs.
- Honor `--server-url`. Validate IDs before inserting them into action URLs and
  let polling reconcile successful silence/dismiss requests with current state.

## Focus lessons

- Focus is initiated by the row's button, never automatically on alert receipt.
  Read origin from the current snapshot by ID so stale requests cannot target a
  newer row. Validate it again before using native/process APIs.
- Try terminal session, TTY, window ID, exact window title, then application.
  Fall back when a narrower target has closed; report fallback warnings honestly.
  Only activate running apps and never guess an ambiguous application fallback.
- Ghostty's core surface ID is not its AppleScript terminal ID. Exact Ghostty
  targeting comes from the hook's outer-TTY probe and cached window/tab/terminal
  IDs; `scripts/register_terminal.py` remains the foreground manual fallback.
- tmux selection requires the supplied absolute socket and a resolved stable pane
  ID. When `tmux_server_pid` is supplied, refuse a socket now served by another
  process: pane IDs restart with the server. Never use an arbitrary inherited
  server. A tmux failure still allows app focus with a warning.
- Pass origin strings as separate arguments to fixed scripts/commands; never
  interpolate them into shell or AppleScript source. Bound external helpers and
  kill/reap timed-out children, including stalled Automation permission prompts.
- Application activation needs no scripting permission; terminal scripting may
  need Automation and generic window-title matching may need Accessibility.
  Keep failure messages actionable and preserve the app's usage description.

## Verification and packaging

Run `cargo test --locked -p desktop-notify-app` for model/focus changes. Update
pure fallback and visibility tests where relevant, then use a real macOS check
for Spaces, full-screen windows, tray behavior, and actual focus targets.

Use `python3 scripts/build.py` from the root for the app used by hooks. It manually
assembles/signs the bundle; packaging changes may need coordinated updates to
that script, `tauri.conf.json`, and `Info.plist`. Keep assets in `icons-src/` and
`icons/` consistent; do not commit generated bundles or `gen/` schemas.
