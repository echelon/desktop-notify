//! The active alert is shared by the REST API and the Tauri tray app.
use std::time::Instant;

use chrono::{DateTime, Utc};

use serde::{Deserialize, Serialize};

pub use notify_types::Notification;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DesktopStatus {
  pub presentation: String,
  pub window_visible: bool,
  pub pid: u32,
  pub displayed_id: Option<String>,
  #[serde(default)]
  pub displayed_ids: Vec<String>,
  pub error: Option<String>,
}

pub struct NotificationState {
  /// Most recently updated first; one entry per session (None is the legacy slot).
  pub active: Vec<Notification>,
  pub audio_id: Option<String>,
  /// Wall-clock deadline for a global snooze. It is compared with the current
  /// time whenever state is touched rather than woken by a timer.
  pub snoozed_until: Option<DateTime<Utc>>,
  /// Global volume percentage, multiplied by the playing row's own volume.
  pub volume: u8,
  /// Global mute; the loop keeps running at zero gain.
  pub muted: bool,
  /// Whether the desktop app shows and focuses its window for new alerts. A
  /// user preference stored here so the stateless app and the web interface
  /// share it, and it survives app restarts.
  pub auto_focus: bool,
  /// Session ID → the tool call an `input_needed` row is waiting on. Tools run in
  /// parallel, so only that call finishing may resume the row to `working`.
  pub waiting_tools: std::collections::HashMap<String, String>,
  pub desktop: DesktopStatus,
  pub desktop_seen: Option<Instant>,
}

impl Default for NotificationState {
  fn default() -> Self {
    Self {
      active: Vec::new(),
      audio_id: None,
      snoozed_until: None,
      volume: notify_types::MAX_VOLUME,
      muted: false,
      auto_focus: true,
      waiting_tools: Default::default(),
      desktop: Default::default(),
      desktop_seen: None,
    }
  }
}

impl NotificationState {
  pub fn desktop_connected(&self) -> bool {
    self
      .desktop_seen
      .is_some_and(|seen| seen.elapsed().as_secs() < 15)
  }
}

/// Launch Services reuses the running tray app across service restarts.
#[cfg(target_os = "macos")]
pub fn launch_desktop_app(address: std::net::SocketAddr) {
  if std::env::var_os("NOTIFY_DISABLE_DESKTOP").is_some() {
    return;
  }
  let default = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../target/desktop/Desktop Notify.app"
  );
  let app = std::env::var("NOTIFY_APP_PATH").unwrap_or_else(|_| default.into());
  if !std::path::Path::new(&app).is_dir() {
    log::warn!("Tauri app missing; run python3 scripts/build.py");
    return;
  }
  let host = if address.is_ipv6() {
    "[::1]"
  } else {
    "127.0.0.1"
  };
  let url = format!("http://{}:{}", host, address.port());
  let mut command = std::process::Command::new("/usr/bin/open");
  command.args(["-g", &app, "--args", "--server-url", &url]);
  match command.status() {
    Ok(status) if status.success() => {}
    result => log::warn!("could not launch Tauri tray app: {:?}", result),
  }
}

#[cfg(not(target_os = "macos"))]
pub fn launch_desktop_app(_address: std::net::SocketAddr) {}
