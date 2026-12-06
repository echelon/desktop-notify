#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bell;
mod focus;
mod model;

use std::sync::{
  atomic::{AtomicBool, Ordering},
  Mutex,
};
use std::time::Duration;

use model::{
  bell_swings, visibility_change, with_auto_focus, Notification, Snapshot, SoundState,
  VisibilityChange,
};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};

const SERVICE: &str = "http://127.0.0.1:43110";
const EVENT: &str = "notification-state";
const OFFLINE: &str = "Cannot reach the notification service. Please try again.";
const TRAY_ICON: &[u8] = include_bytes!("../icons/tray.png");
/// How often a resting bell checks the last poll for a reason to swing.
const BELL_IDLE_INTERVAL: Duration = Duration::from_millis(200);

struct AppState {
  service: String,
  client: reqwest::Client,
  snapshot: Mutex<Snapshot>,
  ready: AtomicBool,
  /// Transient UI state: set by Clear all so the poll that observes the emptied
  /// list keeps the window open instead of hiding it. Consumed by the first
  /// connected empty poll, so it cannot suppress a later, unrelated hide.
  keep_open_when_emptied: AtomicBool,
}

fn show_window(app: &AppHandle) {
  if let Some(window) = app.get_webview_window("main") {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
  }
}

fn hide(app: &AppHandle) {
  if let Some(window) = app.get_webview_window("main") {
    let _ = window.hide();
  }
}

#[tauri::command]
fn hide_window(app: AppHandle) {
  hide(&app);
}

#[tauri::command]
fn get_snapshot(state: State<'_, AppState>) -> Snapshot {
  state
    .snapshot
    .lock()
    .unwrap_or_else(|e| e.into_inner())
    .clone()
}

#[tauri::command]
async fn focus_notification(
  id: String,
  state: State<'_, AppState>,
) -> Result<focus::FocusResult, String> {
  let origin = {
    let snapshot = state.snapshot.lock().unwrap_or_else(|e| e.into_inner());
    let notification = snapshot
      .notifications
      .iter()
      .find(|n| n.id == id)
      .ok_or("This notification has been replaced or dismissed.")?;
    notification
      .origin
      .clone()
      .ok_or("This notification has no terminal information.")?
  };
  // Focusing a row means the user is attending to it, so it also Dismisses that
  // row (`POST /acknowledge/{id}`), which stops its sound. This runs alongside
  // the native focus so the sound stops at once and an offline service never
  // delays focusing. It is per-row: other sessions keep alerting, and a quiet
  // or replaced ID is harmlessly ignored by the service.
  let focusing = tauri::async_runtime::spawn_blocking(move || focus::focus(&origin));
  let (result, _) = tokio::join!(focusing, update_notification(&id, "acknowledge", &state));
  let result = result.map_err(|e| e.to_string())?;
  // Afterwards, so recording never delays focusing. It only stamps the row's
  // `user_action_at`; an offline service or a replaced row is not an error.
  let _ = update_notification(&id, "focused", &state).await;
  result
}

#[tauri::command]
fn window_ready(app: AppHandle, state: State<'_, AppState>) {
  state.ready.store(true, Ordering::SeqCst);
  // With auto-focus off, a launch (often by a hook for a new alert) stays in
  // the tray too; the user opens the window from the tray icon.
  let snapshot = state.snapshot.lock().unwrap_or_else(|e| e.into_inner());
  let show = !snapshot.notifications.is_empty() && snapshot.sound.auto_focus;
  drop(snapshot);
  if show {
    show_window(&app);
  }
}

/// Per-row dismissal: moves an alerting row to its quiet state and keeps it.
#[tauri::command]
async fn acknowledge_notification(id: String, state: State<'_, AppState>) -> Result<(), String> {
  update_notification(&id, "acknowledge", &state).await
}

#[tauri::command]
async fn dismiss_notification(id: String, state: State<'_, AppState>) -> Result<(), String> {
  update_notification(&id, "dismiss", &state).await
}

/// Stop sound is global: it acknowledges every alerting row (`POST /sound/stop`).
#[tauri::command]
async fn stop_all_sound(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
  let request = state.client.post(format!("{}/sound/stop", state.service));
  update_sound(&app, &state, request).await
}

/// The service records `now + seconds` as a wall-clock deadline and resumes
/// the shared loop once a later poll observes that the deadline has passed.
#[tauri::command]
async fn snooze_sound(
  seconds: i64,
  app: AppHandle,
  state: State<'_, AppState>,
) -> Result<(), String> {
  let request = state
    .client
    .post(format!("{}/sound/snooze", state.service))
    .json(&serde_json::json!({ "seconds": seconds }));
  update_sound(&app, &state, request).await
}

/// Global volume and mute (`POST /sound/volume`).
#[tauri::command]
async fn set_sound_volume(
  volume: Option<u8>,
  muted: Option<bool>,
  app: AppHandle,
  state: State<'_, AppState>,
) -> Result<(), String> {
  let request = state
    .client
    .post(format!("{}/sound/volume", state.service))
    .json(&serde_json::json!({ "volume": volume, "muted": muted }));
  update_sound(&app, &state, request).await
}

/// Auto-focus (`POST /desktop/auto_focus`): whether new alerts may show and
/// focus the window. The service stores it; the poller reads it from `/sound`.
#[tauri::command]
async fn set_auto_focus(
  enabled: bool,
  app: AppHandle,
  state: State<'_, AppState>,
) -> Result<(), String> {
  let request = state
    .client
    .post(format!("{}/desktop/auto_focus", state.service))
    .json(&serde_json::json!({ "enabled": enabled }));
  update_sound(&app, &state, request).await
}

/// Clear all (`POST /stop`): removes every row, cancels any snooze, and stops
/// all audio. The next poll reconciles the rows; unlike clearing the last row
/// one at a time, the window stays open (showing "All caught up").
#[tauri::command]
async fn clear_all_notifications(state: State<'_, AppState>) -> Result<(), String> {
  state.keep_open_when_emptied.store(true, Ordering::SeqCst);
  let result = state
    .client
    .post(format!("{}/stop", state.service))
    .send()
    .await
    .map_err(|_| OFFLINE.to_string())
    .and_then(|r| r.error_for_status().map_err(|e| e.to_string()));
  if let Err(error) = result {
    state.keep_open_when_emptied.store(false, Ordering::SeqCst);
    return Err(error);
  }
  Ok(())
}

/// Opens the service's web interface (task management and the REST API
/// reference) in the default browser. The URL is the validated local service.
#[tauri::command]
fn open_web_interface(state: State<'_, AppState>) -> Result<(), String> {
  #[cfg(target_os = "macos")]
  {
    std::process::Command::new("/usr/bin/open")
      .arg(format!("{}/", state.service))
      .status()
      .map_err(|e| e.to_string())
      .and_then(|status| {
        status
          .success()
          .then_some(())
          .ok_or_else(|| "Could not open the web interface.".to_string())
      })
  }
  #[cfg(not(target_os = "macos"))]
  {
    Err(format!("Open {}/ in a browser.", state.service))
  }
}

async fn update_sound(
  app: &AppHandle,
  state: &AppState,
  request: reqwest::RequestBuilder,
) -> Result<(), String> {
  let sound: SoundState = request
    .send()
    .await
    .map_err(|_| OFFLINE.to_string())?
    .error_for_status()
    .map_err(|e| e.to_string())?
    .json()
    .await
    .map_err(|e| e.to_string())?;
  // Show the new sound state immediately; row states follow on the next poll.
  let snapshot = {
    let mut snapshot = state.snapshot.lock().unwrap_or_else(|e| e.into_inner());
    snapshot.sound = sound;
    snapshot.clone()
  };
  let _ = app.emit(EVENT, &snapshot);
  Ok(())
}

/// IDs are server-generated hex strings; never allow user text into a URL path.
fn valid_id(id: &str) -> Result<(), String> {
  if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
    return Err("Invalid notification ID".into());
  }
  Ok(())
}

async fn update_notification(id: &str, action: &str, state: &AppState) -> Result<(), String> {
  valid_id(id)?;
  state
    .client
    .post(format!("{}/{action}/{id}", state.service))
    .send()
    .await
    .map_err(|_| OFFLINE.to_string())?
    .error_for_status()
    .map_err(|e| e.to_string())?;
  // The poller reconciles state and hides only if there is no newer alert.
  Ok(())
}

/// Older services have no `/sound`; treat that as unsnoozed rather than offline.
async fn read_sound(client: &reqwest::Client, service: &str) -> SoundState {
  let response = client.get(format!("{service}/sound")).send().await;
  match response.and_then(|r| r.error_for_status()) {
    Ok(response) => response.json().await.unwrap_or_default(),
    Err(_) => SoundState::default(),
  }
}

async fn read_notifications(
  client: &reqwest::Client,
  service: &str,
) -> Result<Vec<Notification>, reqwest::Error> {
  client
    .get(format!("{service}/notifications"))
    .send()
    .await?
    .error_for_status()?
    .json()
    .await
}

fn start_polling(app: AppHandle) {
  tauri::async_runtime::spawn(async move {
    let mut tick = 0u32;
    loop {
      let state = app.state::<AppState>();
      // `/notifications` is read first: the service resumes an elapsed snooze
      // on that poll, so the following `/sound` read already reflects it.
      let result = read_notifications(&state.client, &state.service).await;
      let sound = match result {
        Ok(_) => Some(read_sound(&state.client, &state.service).await),
        Err(_) => None,
      };
      let (snapshot, change, changed) = {
        let mut previous = state.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        let next = match result {
          Ok(notifications) => Snapshot {
            notifications,
            sound: sound.unwrap_or_default(),
            service: state.service.clone(),
            connected: true,
            error: None,
          },
          Err(_) => Snapshot {
            notifications: previous.notifications.clone(),
            sound: previous.sound.clone(),
            service: state.service.clone(),
            connected: false,
            error: Some("Waiting for the notification service…".into()),
          },
        };
        let change = visibility_change(
          &previous
            .notifications
            .iter()
            .map(|n| n.id.as_str())
            .collect::<Vec<_>>(),
          &next
            .notifications
            .iter()
            .map(|n| (n.id.as_str(), n.state.is_alerting()))
            .collect::<Vec<_>>(),
        );
        let kept_open = next.connected
          && next.notifications.is_empty()
          && state.keep_open_when_emptied.swap(false, Ordering::SeqCst);
        let change = if kept_open && change == VisibilityChange::Hide {
          VisibilityChange::Keep
        } else {
          change
        };
        // Auto-focus off: alerts still sound, list, and animate the bell, but
        // never raise, show, or focus the window; a visible one stays put.
        let change = with_auto_focus(change, next.sound.auto_focus);
        let changed = *previous != next;
        *previous = next.clone();
        (next, change, changed)
      };
      if changed {
        let _ = app.emit(EVENT, &snapshot);
        if let Some(tray) = app.tray_by_id("main") {
          let alerting = snapshot
            .notifications
            .iter()
            .filter(|n| n.state.is_alerting())
            .count();
          let tooltip = if snapshot.notifications.is_empty() {
            "Desktop Notify — All caught up".into()
          } else {
            format!(
              "Desktop Notify — {alerting} of {} agent task{} need attention",
              snapshot.notifications.len(),
              if snapshot.notifications.len() == 1 {
                ""
              } else {
                "s"
              }
            )
          };
          let _ = tray.set_tooltip(Some(&tooltip));
        }
      }
      if state.ready.load(Ordering::SeqCst) {
        match change {
          VisibilityChange::Show => show_window(&app),
          VisibilityChange::Hide => hide(&app),
          VisibilityChange::Keep => {}
        }
      }
      if changed || tick % 10 == 0 {
        let visible = app
          .get_webview_window("main")
          .is_some_and(|w| w.is_visible().unwrap_or(false));
        let report = serde_json::json!({
          "presentation": "tauri", "window_visible": visible, "pid": std::process::id(),
          "displayed_id": snapshot.notifications.first().map(|n| &n.id),
          "displayed_ids": snapshot.notifications.iter().map(|n| &n.id).collect::<Vec<_>>(),
          "error": snapshot.error,
        });
        let _ = state
          .client
          .post(format!("{}/desktop/status", state.service))
          .json(&report)
          .send()
          .await;
      }
      tick = tick.wrapping_add(1);
      tokio::time::sleep(Duration::from_millis(400)).await;
    }
  });
}

/// Animates the tray bell while the last poll says the alert sound is active. The
/// only state here is the animation's position; the decision is reread from the
/// snapshot on every step. This is a dedicated thread, not an async task, because
/// each icon update blocks until the main thread has applied it.
fn start_bell_animation(app: AppHandle) -> tauri::Result<()> {
  let icon = Image::from_bytes(TRAY_ICON)?;
  let swing = bell::swing_frames(icon.rgba(), icon.width(), icon.height());
  std::thread::spawn(move || {
    let mut position = None;
    loop {
      let swinging = {
        let state = app.state::<AppState>();
        let snapshot = state.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        bell_swings(&snapshot)
      };
      let next = bell::next_position(position, swinging);
      if next == position {
        std::thread::sleep(BELL_IDLE_INTERVAL);
        continue;
      }
      position = next;
      if let Some(tray) = app.tray_by_id("main") {
        let image = match position {
          Some(frame) => Image::new(&swing.frames[frame], swing.width, swing.height),
          None => Image::new(icon.rgba(), icon.width(), icon.height()),
        };
        // Only the resting bell is a template, which macOS tints to match the
        // menu bar; a template would lose the swing's gold. Setting both together
        // avoids a visible flicker between the two updates.
        let _ = tray.set_icon_with_as_template(Some(image), position.is_none());
      }
      std::thread::sleep(bell::FRAME_INTERVAL);
    }
  });
  Ok(())
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
  let show = MenuItem::with_id(app, "show", "Show Notifications", true, None::<&str>)?;
  let hide_item = MenuItem::with_id(app, "hide", "Hide to Tray", true, None::<&str>)?;
  let quit = MenuItem::with_id(app, "quit", "Quit Desktop Notify", true, None::<&str>)?;
  let menu = Menu::with_items(
    app,
    &[
      &show,
      &hide_item,
      &PredefinedMenuItem::separator(app)?,
      &quit,
    ],
  )?;
  TrayIconBuilder::with_id("main")
    .icon(Image::from_bytes(TRAY_ICON)?)
    .icon_as_template(true)
    .tooltip("Desktop Notify")
    .menu(&menu)
    .show_menu_on_left_click(false)
    .on_menu_event(|app, event| match event.id.as_ref() {
      "show" => show_window(app),
      "hide" => hide(app),
      "quit" => app.exit(0),
      _ => {}
    })
    .on_tray_icon_event(|tray, event| {
      if matches!(
        event,
        TrayIconEvent::Click {
          button: MouseButton::Left,
          button_state: MouseButtonState::Up,
          ..
        }
      ) {
        show_window(tray.app_handle());
      }
    })
    .build(app)?;
  Ok(())
}

fn main() {
  let args: Vec<_> = std::env::args().collect();
  let service = args
    .windows(2)
    .find(|a| a[0] == "--server-url")
    .map(|a| a[1].clone())
    .unwrap_or_else(|| SERVICE.into());
  let url = reqwest::Url::parse(&service).expect("valid notification service URL");
  assert!(
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
    "notification service must use local HTTP"
  );
  let client = reqwest::Client::builder()
    .no_proxy()
    .timeout(Duration::from_secs(2))
    .build()
    .expect("create local notification service client");
  tauri::Builder::default()
    .manage(AppState {
      service: service.trim_end_matches('/').into(),
      client,
      snapshot: Mutex::new(Snapshot::default()),
      ready: AtomicBool::new(false),
      keep_open_when_emptied: AtomicBool::new(false),
    })
    .invoke_handler(tauri::generate_handler![
      get_snapshot,
      window_ready,
      hide_window,
      focus_notification,
      dismiss_notification,
      acknowledge_notification,
      stop_all_sound,
      open_web_interface,
      snooze_sound,
      set_sound_volume,
      set_auto_focus,
      clear_all_notifications
    ])
    .setup(|app| {
      #[cfg(target_os = "macos")]
      app.set_activation_policy(tauri::ActivationPolicy::Accessory);
      build_tray(app)?;
      start_bell_animation(app.handle().clone())?;
      if let Some(window) = app.get_webview_window("main") {
        // Match Todo's always-on-top, all-Spaces behavior. Add full-screen
        // auxiliary behavior so alerts can also appear over full-screen apps.
        #[cfg(target_os = "macos")]
        unsafe {
          use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
          let raw = window.ns_window()? as *mut NSWindow;
          let native = &*raw;
          native.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
              | NSWindowCollectionBehavior::FullScreenAuxiliary,
          );
          native.setLevel(25); // macOS status-window level, above normal floating windows.
        }
        if let Ok(Some(monitor)) = window.current_monitor() {
          let area = monitor.work_area();
          let size = window.outer_size()?;
          let gap = (20.0 * monitor.scale_factor()) as i32;
          let _ = window.set_position(tauri::PhysicalPosition::new(
            area.position.x + area.size.width as i32 - size.width as i32 - gap,
            area.position.y + gap,
          ));
        }
      }
      start_polling(app.handle().clone());
      Ok(())
    })
    .on_window_event(|window, event| match event {
      tauri::WindowEvent::CloseRequested { api, .. } => {
        api.prevent_close();
        let _ = window.hide();
      }
      tauri::WindowEvent::Resized(_) if window.is_minimized().unwrap_or(false) => {
        let _ = window.hide();
      }
      _ => {}
    })
    .build(tauri::generate_context!())
    .expect("build Desktop Notify")
    .run(|app, event| {
      if let tauri::RunEvent::Reopen { .. } = event {
        show_window(app);
      }
    });
}
