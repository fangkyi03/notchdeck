#![recursion_limit = "256"]
mod calendar;
mod config;
mod devices;
mod extras;
mod geom;
mod net;
mod runtime;
mod shelf;
mod translate;
mod fullscreen;
mod mcp;
mod media;
mod messages;
mod plugins;
mod sysmon;
mod tasks;
mod tray;
mod usage;

use serde_json::Value;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

pub(crate) struct AppState {
    pub(crate) config: Mutex<Value>,
    pub(crate) sys: Mutex<sysmon::SysMon>,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> { tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string()) }

/* ------------------------------ config ------------------------------ */

#[tauri::command]
fn get_config(state: State<AppState>) -> Value {
    state.config.lock().unwrap().clone()
}

#[tauri::command]
fn save_config(app: AppHandle, state: State<AppState>, config: Value) -> Result<(), String> {
    config::save(&config)?;
    let problems = runtime::apply(&app, &config);
    if !problems.is_empty() {
        let _ = app.emit("runtime-problems", problems);
    }
    net::set_override(config.get("proxy").and_then(|v| v.as_str()).unwrap_or(""));
    mcp::apply_config(&app, &config);
    *state.config.lock().unwrap() = config.clone();
    tray::apply_display_mode(&app, &config);
    app.emit("config-changed", config).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_dnd(app: AppHandle, enabled: bool, until: Option<i64>) {
    config::set_dnd(&app, enabled, until.unwrap_or(0));
}

#[tauri::command]
async fn check_network(state: State<'_, AppState>, custom_url: Option<String>) -> Result<net::NetDiagnostics, String> {
    let cfg = state.config.lock().unwrap().clone();
    blocking(move || net::diagnose(&cfg, custom_url.as_deref())).await
}

#[tauri::command]
fn store_get(key: String) -> Value {
    extras::store_get(&key)
}

#[tauri::command]
fn store_set(key: String, value: Value) -> Result<(), String> {
    extras::store_set(&key, &value)
}

/* ------------------------------- data ------------------------------- */

#[tauri::command]
fn get_sys(state: State<AppState>) -> sysmon::SysStats {
    state.sys.lock().unwrap().sample()
}

#[tauri::command]
async fn get_procs(app: AppHandle, by_mem: bool) -> Result<Vec<sysmon::Proc>, String> {
    blocking(move || app.state::<AppState>().sys.lock().unwrap().processes(by_mem, 7)).await
}

#[tauri::command]
async fn get_usage(state: State<'_, AppState>, force: Option<bool>) -> Result<Vec<usage::Column>, String> {
    let cfg = state.config.lock().unwrap().clone();
    blocking(move || usage::fetch_all(&cfg, force.unwrap_or(false))).await
}

#[tauri::command]
async fn get_media() -> Result<Option<media::Media>, String> {
    blocking(media::get).await
}

#[tauri::command]
async fn media_control(action: String, value: Option<f64>) -> Result<(), String> {
    blocking(move || media::control(&action, value.unwrap_or(0.0))).await
}

#[tauri::command]
async fn get_lyrics(title: String, artist: String, album: String, duration: f64) -> Result<Vec<media::LyricLine>, String> {
    blocking(move || media::lyrics(&title, &artist, &album, duration)).await
}

#[tauri::command]
async fn get_weather(state: State<'_, AppState>, force: Option<bool>) -> Result<extras::Weather, String> {
    let city = state.config.lock().unwrap().get("weatherCity").and_then(|v| v.as_str()).unwrap_or("").to_string();
    blocking(move || extras::weather(&city, force.unwrap_or(false))).await?
}

#[tauri::command]
fn clip_list() -> Vec<extras::ClipItem> {
    extras::clips()
}

#[tauri::command]
fn clip_copy(text: String) -> Result<(), String> {
    extras::clip_copy(&text)
}

#[tauri::command]
fn clip_update(index: usize, action: String) {
    extras::clip_update(index, &action)
}

#[tauri::command]
async fn clip_restore(index: usize) -> Result<(), String> {
    blocking(move || extras::clip_restore(index)).await?
}

#[tauri::command]
fn clip_clear() {
    extras::clip_clear()
}

#[tauri::command]
fn secret_set(id: String, value: String) -> Result<(), String> {
    usage::secret_set(&id, &value)
}

#[tauri::command]
fn secret_has(id: String) -> bool {
    usage::secret_get(&id).is_some()
}

#[tauri::command]
fn shelf_info(paths: Vec<String>) -> Vec<shelf::FileInfo> {
    shelf::info(&paths)
}

#[tauri::command]
async fn shelf_action(action: String, paths: Vec<String>) -> Result<(), String> {
    blocking(move || match action.as_str() {
        "open" => paths.first().map(|p| shelf::open(p)).unwrap_or(Ok(())),
        "reveal" => paths.first().map(|p| shelf::reveal(p)).unwrap_or(Ok(())),
        "copy" => shelf::copy_files(&paths),
        _ => Err("unknown action".into()),
    })
    .await?
}

#[tauri::command]
async fn translate_text(state: State<'_, AppState>, text: String, target: String) -> Result<String, String> {
    let cfg = state.config.lock().unwrap().clone();
    blocking(move || translate::translate(&cfg, &text, &target)).await?
}

#[tauri::command]
async fn calendar_events(state: State<'_, AppState>, force: Option<bool>) -> Result<calendar::CalResult, String> {
    let cfg = state.config.lock().unwrap().clone();
    blocking(move || calendar::events(&cfg, force.unwrap_or(false))).await
}

#[tauri::command]
fn calendar_import(text: String) -> Vec<calendar::Event> {
    calendar::import(&text)
}

#[tauri::command]
fn set_arrow_keys(app: AppHandle, on: bool) {
    runtime::set_arrow_keys(&app, on);
}

#[tauri::command]
fn get_agents() -> Vec<tasks::AgentTask> {
    tasks::agents()
}

#[tauri::command]
fn get_builds() -> Vec<tasks::Build> {
    tasks::builds()
}

#[tauri::command]
fn get_mcp_tasks() -> Vec<mcp::McpTask> {
    mcp::tasks()
}

#[tauri::command]
fn get_mcp_status() -> mcp::McpStatus {
    mcp::status()
}

#[tauri::command]
fn remove_mcp_task(app: AppHandle, id: String) -> bool {
    mcp::remove_task_by_id(&app, &id)
}

#[tauri::command]
fn clear_mcp_tasks(app: AppHandle, all: Option<bool>) -> usize {
    mcp::clear_completed(&app, all.unwrap_or(false))
}

#[tauri::command]
async fn refresh_mcp_task(app: AppHandle, id: String) -> Result<Vec<mcp::McpTask>, String> {
    blocking(move || mcp::refresh_task(&app, &id)).await?
}

#[tauri::command]
async fn merge_mcp_mr(app: AppHandle, id: String) -> Result<Vec<mcp::McpTask>, String> {
    blocking(move || mcp::merge_gitlab_mr(&app, &id)).await?
}

#[tauri::command]
fn list_plugins() -> Vec<plugins::LoadedPlugin> {
    plugins::list()
}

#[tauri::command]
fn reload_plugins(app: AppHandle) -> Vec<plugins::LoadedPlugin> {
    let list = plugins::reload();
    let _ = app.emit("plugins-changed", &list);
    list
}

#[tauri::command]
fn toggle_plugin(app: AppHandle, id: String, enabled: bool) -> Vec<plugins::LoadedPlugin> {
    plugins::toggle(&app, &id, enabled)
}

#[tauri::command]
fn open_plugins_dir() -> Result<(), String> {
    plugins::open_dir()
}

#[tauri::command]
async fn run_plugin_action(app: AppHandle, plugin_id: String, action_id: String, task_id: Option<String>) -> Result<String, String> {
    blocking(move || plugins::run_action(&app, &plugin_id, &action_id, task_id.as_deref())).await?
}

#[tauri::command]
async fn run_plugin_batch_action(app: AppHandle, plugin_id: String, tab_id: String, action_id: String, task_ids: Vec<String>) -> Result<String, String> {
    blocking(move || plugins::run_batch_action(&app, &plugin_id, &tab_id, &action_id, &task_ids)).await?
}

#[tauri::command]
fn install_plugin(app: AppHandle, manifest: serde_json::Value, files: Option<std::collections::HashMap<String, String>>) -> Result<plugins::LoadedPlugin, String> {
    plugins::install_from_value(&app, manifest, files)
}

#[tauri::command]
async fn install_plugin_from_url(app: AppHandle, url: String) -> Result<plugins::LoadedPlugin, String> {
    blocking(move || plugins::install_from_url(&app, &url)).await?
}

#[tauri::command]
fn remove_plugin(app: AppHandle, id: String) -> Result<Vec<plugins::LoadedPlugin>, String> {
    plugins::remove(&app, &id)
}

#[tauri::command]
async fn refresh_builds(app: AppHandle) -> Result<Vec<tasks::Build>, String> {
    blocking(move || { tasks::refresh_jenkins(&app); tasks::builds() }).await
}

#[tauri::command]
async fn jenkins_params(app: AppHandle, job: String) -> Result<Vec<tasks::Param>, String> {
    let cfg = app.state::<AppState>().config.lock().unwrap().clone();
    blocking(move || tasks::job_params(&cfg, &job)).await?
}

#[tauri::command]
async fn jenkins_build(app: AppHandle, job: String, params: std::collections::HashMap<String, String>) -> Result<(), String> {
    let cfg = app.state::<AppState>().config.lock().unwrap().clone();
    blocking(move || tasks::trigger(&cfg, &job, &params)).await??;
    // Pick up the new build soon (it sits in the queue for a few seconds first).
    std::thread::spawn(move || { for _ in 0..3 { std::thread::sleep(std::time::Duration::from_secs(6)); tasks::refresh_jenkins(&app); } });
    Ok(())
}

/// Open an http(s) link in the default browser.
pub(crate) fn open_url_internal(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("bad url".into());
    }
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(windows)]
    let r = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).creation_flags(0x0800_0000).spawn()
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    open_url_internal(&url)
}

#[tauri::command]
fn get_devices() -> Vec<devices::Device> {
    devices::devices()
}

#[tauri::command]
fn drag_icon() -> String {
    shelf::drag_icon()
}

#[tauri::command]
fn set_click_through(app: AppHandle, on: bool) {
    runtime::set_click_through(&app, on)
}

#[tauri::command]
fn get_messages() -> messages::Messages {
    messages::get()
}

#[tauri::command]
async fn open_message_app(id: String) -> Result<(), String> {
    blocking(move || messages::open(&id)).await
}

/* ------------------------------ window ------------------------------ */

fn want_monitor(app: &AppHandle) -> String {
    app.state::<AppState>().config.lock().unwrap().get("monitor").and_then(|v| v.as_str()).unwrap_or("").to_string()
}

/// Size and place the island on its display. See `geom::place` for the meaning of x / y.
#[tauri::command]
fn place_island(app: AppHandle, width: f64, height: f64, x: f64, y: f64, dock: Option<String>) -> Result<(f64, f64), String> {
    let win = app.get_webview_window("main").ok_or("no main window")?;
    let mon = geom::pick(&app, &win, &want_monitor(&app)).ok_or("no monitor")?;
    let d = geom::Dock::parse(dock.as_deref().unwrap_or("top"));
    #[cfg(target_os = "macos")]
    set_level(&win, if matches!(d, geom::Dock::Top) { 1000 } else { 19 });
    geom::place(&win, &mon, d, width, height, x, y)
}

/// Follow the cursor while dragging (across displays; snaps to top / left / right).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn drag_island(app: AppHandle, hw: f64, hh: f64, vw: f64, vh: f64, grab_x: f64, grab_y: f64, min_y: f64) -> Result<geom::DragResult, String> {
    let win = app.get_webview_window("main").ok_or("no main window")?;
    let r = geom::drag(&win, (hw, hh), (vw, vh), (grab_x, grab_y), min_y)?;
    #[cfg(target_os = "macos")]
    set_level(&win, if matches!(r.dock, geom::Dock::Top) { 1000 } else { 19 });
    Ok(r)
}

#[derive(serde::Serialize)]
struct MonitorInfo {
    key: String,
    name: String,
    width: u32,
    height: u32,
    primary: bool,
}

#[tauri::command]
fn list_monitors(app: AppHandle) -> Vec<MonitorInfo> {
    let Some(win) = app.get_webview_window("main") else { return vec![] };
    geom::monitors(&win)
        .into_iter()
        .map(|m| MonitorInfo { width: m.lw() as u32, height: m.lh() as u32, key: m.key, name: m.name, primary: m.primary })
        .collect()
}

#[tauri::command]
fn show_island(app: AppHandle) {
    let menubar_only = tray::display_mode(&app.state::<AppState>().config.lock().unwrap()) == "menubar";
    if menubar_only {
        return;
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        raise_above_menubar(&w);
    }
}

#[tauri::command]
fn hide_popover(app: AppHandle) {
    tray::close_popover(&app);
}

#[tauri::command]
fn resize_popover(app: AppHandle, width: f64, height: f64) -> Result<(), String> {
    let win = app.get_webview_window("main").ok_or("no main window")?;
    win.set_size(tauri::LogicalSize::new(width, height)).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_settings(app: AppHandle) -> Result<(), String> {
    open_settings_window(&app)
}

pub(crate) fn open_settings_window(app: &AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return Ok(());
    }
    WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title(if is_en(&app.state::<AppState>().config.lock().unwrap()) { "NotchDeck Settings" } else { "NotchDeck 设置" })
        .inner_size(860.0, 640.0)
        .min_inner_size(680.0, 480.0)
        .disable_drag_drop_handler()
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// macOS window level. Top-docked: 1000 so the notch covers the menu bar.
/// Bottom / side-docked: 19, just under the Dock (20) but above normal windows,
/// so the island never covers the Dock.
#[cfg(target_os = "macos")]
fn set_level(w: &tauri::WebviewWindow, level: isize) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    if let Ok(ptr) = w.ns_window() {
        let ptr = ptr as usize;
        let _ = w.run_on_main_thread(move || unsafe {
            let obj = &*(ptr as *const AnyObject);
            let _: () = msg_send![obj, setLevel: level];
        });
    }
}

/// macOS: floating windows sit *below* the menu bar. Lift the island above it.
#[cfg(target_os = "macos")]
pub(crate) fn raise_above_menubar(w: &tauri::WebviewWindow) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    if let Ok(ptr) = w.ns_window() {
        let ptr = ptr as usize;
        let _ = w.run_on_main_thread(move || unsafe {
            let obj = &*(ptr as *const AnyObject);
            // NSScreenSaverWindowLevel: newer macOS draws the menu bar above status level,
            // so a notch overlay has to sit higher to cover it.
            let _: () = msg_send![obj, setLevel: 1000isize];
            // canJoinAllSpaces | stationary | ignoresCycle
            let _: () = msg_send![obj, setCollectionBehavior: (1usize << 0) | (1usize << 4) | (1usize << 6)];
            let _: () = msg_send![obj, setHasShadow: false];
        });
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn raise_above_menubar(_w: &tauri::WebviewWindow) {}

#[cfg(windows)]
fn own_hwnd(w: &tauri::WebviewWindow) -> isize {
    w.hwnd().map(|h| h.0 as isize).unwrap_or(0)
}
#[cfg(not(windows))]
fn own_hwnd(_w: &tauri::WebviewWindow) -> isize {
    0
}

/// Polls the cursor so hover works even when the window is not focused
/// (WebViews don't reliably receive mouse-enter in inactive windows),
/// and hides the island while another app is full screen.
fn spawn_watchers(app: AppHandle) {
    std::thread::spawn(move || {
        let mut inside_last = false;
        let mut hidden = false;
        let mut tick = 0u32;
        loop {
            let sleep_ms = if hidden || tray::is_popover_open() { 350 } else { 80 };
            std::thread::sleep(Duration::from_millis(sleep_ms));
            tick = tick.wrapping_add(1);
            let Some(win) = app.get_webview_window("main") else { continue };

            if tray::is_popover_open() {
                continue;
            }
            if tick.is_multiple_of(if hidden { 3 } else { 10 }) {
                let (menubar_only, hide_fs) = {
                    let state = app.state::<AppState>();
                    let c = state.config.lock().unwrap();
                    (
                        tray::display_mode(&c) == "menubar",
                        c.get("hideOnFullscreen").and_then(|v| v.as_bool()).unwrap_or(true),
                    )
                };
                if menubar_only {
                    if !hidden {
                        hidden = true;
                        let _ = win.hide();
                    }
                    continue;
                }
                let fs = hide_fs && fullscreen::foreground_is_fullscreen(own_hwnd(&win));
                if fs != hidden {
                    hidden = fs;
                    let _ = if fs { win.hide() } else { win.show() };
                }
            }
            if hidden {
                continue;
            }
            let (Some((cx, cy)), Some((wx, wy, ww, wh))) = (geom::cursor(&win), geom::window_rect(&win)) else { continue };
            let inside = cx >= wx - 2.0 && cx <= wx + ww + 2.0 && cy >= wy - 4.0 && cy <= wy + wh + 2.0;
            // Window-logical coordinates for the page.
            // Global units per logical px: points on macOS (1), physical px on Windows.
            #[cfg(target_os = "macos")]
            let unit = 1.0;
            #[cfg(not(target_os = "macos"))]
            let unit = win.scale_factor().unwrap_or(1.0);
            let lx = (cx - wx) / unit;
            let ly = (cy - wy) / unit;
            if inside != inside_last || inside {
                inside_last = inside;
                let _ = app.emit_to("main", "island-cursor", (inside, lx, ly));
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .plugin(runtime::shortcut_plugin())
        .plugin(tauri_plugin_drag::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(AppState { config: Mutex::new(config::load()), sys: Mutex::new(sysmon::SysMon::new()) })
        .invoke_handler(tauri::generate_handler![
            get_config, save_config, set_dnd, check_network, store_get, store_set, get_sys, get_procs, get_usage, get_media, media_control, get_lyrics,
            get_weather, clip_list, clip_copy, clip_restore, clip_update, clip_clear, place_island, drag_island, list_monitors, show_island, open_settings,
            secret_set, secret_has, get_messages, open_message_app, set_click_through,
            shelf_info, shelf_action, drag_icon, translate_text, calendar_events, calendar_import, get_devices, get_agents, get_builds, refresh_builds, open_url, jenkins_params, jenkins_build, set_arrow_keys,
            get_mcp_tasks, get_mcp_status, remove_mcp_task, clear_mcp_tasks, refresh_mcp_task, merge_mcp_mr,
            list_plugins, reload_plugins, toggle_plugin, open_plugins_dir, run_plugin_action, run_plugin_batch_action, install_plugin, install_plugin_from_url, remove_plugin, hide_popover, resize_popover
        ])
        .setup(|app| {
            net::set_override(app.state::<AppState>().config.lock().unwrap().get("proxy").and_then(|v| v.as_str()).unwrap_or(""));
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            mcp::load_persisted();
            plugins::reload();
            tray::init(app.handle())?;

            let h = app.handle().clone();
            extras::spawn_clipboard_watcher(app.handle().clone(), move || {
                let state = h.state::<AppState>();
                let c = state.config.lock().unwrap();
                let flags = (
                    c.get("clipboard").and_then(|v| v.as_bool()).unwrap_or(true),
                    c.get("clipboardImages").and_then(|v| v.as_bool()).unwrap_or(true),
                );
                flags
            });
            spawn_watchers(app.handle().clone());
            #[cfg(windows)]
            messages::spawn(app.handle().clone());
            devices::spawn(app.handle().clone());
            tasks::spawn(app.handle().clone());
            let cfg = app.state::<AppState>().config.lock().unwrap().clone();
            mcp::apply_config(app.handle(), &cfg);
            mcp::spawn_poller(app.handle().clone());
            plugins::spawn_pollers();
            tray::apply_display_mode(app.handle(), &cfg);
            for p in runtime::apply(app.handle(), &cfg) {
                eprintln!("[notchdeck] {p}");
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running NotchDeck");
}

/// UI language for native strings (tray menu, window titles): config "lang", else the OS locale.
pub(crate) fn is_en(cfg: &serde_json::Value) -> bool {
    match cfg.get("lang").and_then(|v| v.as_str()) {
        Some("zh") => false,
        Some("en") => true,
        _ => !sys_locale::get_locale().unwrap_or_default().to_lowercase().starts_with("zh"),
    }
}
