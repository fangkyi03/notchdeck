//! Dynamic macOS/Windows system tray (menu bar) status title & MCP task dropdown.
//!
//! Supports three display modes (`cfg.displayMode`):
//! - `"island"`  : floating Dynamic Island only (compact icon in menu bar)
//! - `"menubar"` : macOS menu bar text + dropdown only (hides floating island)
//! - `"both"`    : both floating island and live menu bar text + dropdown

use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager};

pub const TRAY_ID: &str = "notchdeck-tray";
static POPOVER_OPEN: AtomicBool = AtomicBool::new(false);

struct TickerState {
    initialized: bool,
    /// id -> (updated_ts, state)
    seen: HashMap<String, (i64, String)>,
    /// Recently updated task spotlighted for a few seconds
    spotlight: Option<(String, Instant)>,
    tick: usize,
    last_title: String,
}

impl Default for TickerState {
    fn default() -> Self {
        Self {
            initialized: false,
            seen: HashMap::new(),
            spotlight: None,
            tick: 0,
            last_title: String::new(),
        }
    }
}

fn ticker() -> &'static Mutex<TickerState> {
    static CELL: OnceLock<Mutex<TickerState>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(TickerState::default()))
}

pub fn is_popover_open() -> bool {
    POPOVER_OPEN.load(Ordering::SeqCst)
}

pub fn close_popover(app: &AppHandle) {
    if !POPOVER_OPEN.swap(false, Ordering::SeqCst) {
        return;
    }
    let _ = app.emit_to("main", "popover-closing", true);
    let h = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        if is_popover_open() {
            return;
        }
        let _ = h.emit_to("main", "popover-mode", false);
        let cfg = h.state::<crate::AppState>().config.lock().unwrap().clone();
        if display_mode(&cfg) == "menubar" {
            if let Some(w) = h.get_webview_window("main") {
                let _ = w.hide();
            }
        }
    });
}

pub fn toggle_popover(app: &AppHandle) {
    if is_popover_open() {
        close_popover(app);
        return;
    }
    let Some(w) = app.get_webview_window("main") else {
        return;
    };
    let cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
    let scale = cfg.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0);
    let pw = ((cfg.pointer("/panel/width").and_then(|v| v.as_f64()).unwrap_or(640.0) * scale) / 2.0).round() * 2.0;
    let ph = (cfg.pointer("/panel/height").and_then(|v| v.as_f64()).unwrap_or(250.0) * scale).round();

    let mons = crate::geom::monitors(&w);
    let cursor = crate::geom::cursor(&w);
    let mon = cursor
        .and_then(|(cx, cy)| mons.iter().find(|m| m.contains(cx, cy)).cloned())
        .or_else(|| mons.iter().find(|m| m.primary).cloned())
        .or_else(|| mons.into_iter().next());

    if let Some(m) = mon {
        let cx = cursor.map(|(x, _)| x).unwrap_or(m.x + m.w / 2.0);
        let px = (cx - pw / 2.0).clamp(m.x + 8.0, (m.x + m.w - pw - 8.0).max(m.x + 8.0)).round();
        let py = (m.y + 40.0).round();
        let _ = w.set_size(LogicalSize::new(pw, ph));
        let _ = w.set_position(LogicalPosition::new(px, py));
    }

    POPOVER_OPEN.store(true, Ordering::SeqCst);
    let _ = app.emit_to("main", "popover-mode", true);
    let _ = w.show();
    crate::raise_above_menubar(&w);
    let _ = w.set_focus();
}

pub fn display_mode(cfg: &Value) -> &str {
    match cfg.get("displayMode").and_then(|v| v.as_str()) {
        Some("menubar") => "menubar",
        Some("island") => "island",
        _ => "both",
    }
}

fn clip(s: &str, max: usize) -> String {
    let single: String = s
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    let s = single.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn strip_leading_bracket(s: &str) -> &str {
    let mut cur = s.trim();
    loop {
        if let Some(rest) = cur.strip_prefix('【') {
            if let Some(idx) = rest.find('】') {
                cur = rest[idx + '】'.len_utf8()..].trim_start();
                continue;
            }
        }
        break;
    }
    if cur.is_empty() { s.trim() } else { cur }
}

fn format_task_bar(t: &crate::mcp::McpTask, spotlight: bool) -> String {
    let icon = if spotlight {
        match t.state.as_str() {
            "done" => "✓",
            "failed" => "✕",
            "warning" => "!",
            _ => "✦",
        }
    } else {
        match t.state.as_str() {
            "running" => "●",
            "warning" => "!",
            "failed" => "✕",
            "pending" => "○",
            "done" => "✓",
            _ => "·",
        }
    };
    let status = match t.state.as_str() {
        "running" => {
            if let Some(p) = t.progress {
                format!("{}%", p.round() as i64)
            } else if !t.steps.is_empty() {
                let d = t.steps.iter().filter(|s| matches!(s.status.as_str(), "done" | "skipped")).count();
                format!("{d}/{}", t.steps.len())
            } else {
                "进行中".into()
            }
        }
        "warning" => "需关注".into(),
        "failed" => "失败".into(),
        "pending" => "待开始".into(),
        "done" => "已完成".into(),
        _ => String::new(),
    };
    let clean = strip_leading_bracket(&t.title);
    let short = clip(clean, 11);
    if status.is_empty() {
        format!("{icon} {short}")
    } else {
        format!("{icon} {short} · {status}")
    }
}

fn summary_bar(tasks: &[crate::mcp::McpTask]) -> String {
    let running = tasks.iter().filter(|t| t.state == "running").count();
    let pending = tasks.iter().filter(|t| t.state == "pending").count();
    let warn = tasks.iter().filter(|t| t.state == "warning").count();
    let failed = tasks.iter().filter(|t| t.state == "failed").count();

    let mut parts: Vec<String> = Vec::new();
    if running > 0 {
        parts.push(format!("进行 {running}"));
    }
    if pending > 0 {
        parts.push(format!("待办 {pending}"));
    }
    if warn > 0 {
        parts.push(format!("!{warn}"));
    }
    if failed > 0 {
        parts.push(format!("✕{failed}"));
    }
    if parts.is_empty() {
        "MCP 0".into()
    } else {
        let icon = if failed > 0 {
            "✕"
        } else if warn > 0 {
            "!"
        } else if running > 0 {
            "●"
        } else {
            "○"
        };
        format!("{icon} {}", parts.join(" · "))
    }
}

fn bar_title(cfg: &Value, tasks: &[crate::mcp::McpTask], detect_updates: bool) -> String {
    if display_mode(cfg) == "island" {
        return String::new();
    }
    if tasks.is_empty() {
        return "MCP 0".into();
    }

    let now = Instant::now();
    let mut st = ticker().lock().unwrap();

    if detect_updates {
        if st.initialized {
            let mut newest_changed: Option<&crate::mcp::McpTask> = None;
            for t in tasks {
                let changed = match st.seen.get(&t.id) {
                    None => true,
                    Some((prev_upd, prev_state)) => {
                        t.state != *prev_state || t.updated != *prev_upd
                    }
                };
                if changed
                    && newest_changed
                        .map(|cur| t.updated > cur.updated)
                        .unwrap_or(true)
                {
                    newest_changed = Some(t);
                }
            }
            if let Some(t) = newest_changed {
                st.spotlight = Some((t.id.clone(), now + Duration::from_secs(8)));
            }
        }
        st.seen.clear();
        for t in tasks {
            st.seen.insert(t.id.clone(), (t.updated, t.state.clone()));
        }
        st.initialized = true;
    }

    // 1. If a task was just updated within the last 8 seconds, spotlight it immediately
    if let Some((ref spot_id, exp)) = st.spotlight {
        if now < exp {
            if let Some(t) = tasks.iter().find(|x| x.id == *spot_id) {
                return format_task_bar(t, true);
            }
        } else {
            st.spotlight = None;
        }
    }

    // 2. Build dynamic rotation frames: running/warning -> failed -> pending -> summary
    let mut by_recent: Vec<&crate::mcp::McpTask> = tasks.iter().collect();
    by_recent.sort_by(|a, b| b.updated.cmp(&a.updated));

    let mut frames: Vec<String> = Vec::new();
    for t in by_recent
        .iter()
        .filter(|t| matches!(t.state.as_str(), "running" | "warning"))
        .take(2)
    {
        frames.push(format_task_bar(t, false));
    }
    if let Some(t) = by_recent.iter().find(|t| t.state == "failed") {
        frames.push(format_task_bar(t, false));
    }
    if let Some(t) = by_recent.iter().find(|t| t.state == "pending") {
        frames.push(format_task_bar(t, false));
    }
    frames.push(summary_bar(tasks));

    let idx = st.tick % frames.len();
    frames[idx].clone()
}

fn task_menu_label(t: &crate::mcp::McpTask) -> String {
    let dot = match t.state.as_str() {
        "running" => "🔵",
        "done" => "🟢",
        "failed" => "🔴",
        "warning" => "🟠",
        _ => "⚪",
    };
    let st = match t.state.as_str() {
        "running" => t
            .progress
            .map(|p| format!("{}%", p.round() as i64))
            .unwrap_or_else(|| "进行中".into()),
        "done" => "已完成".into(),
        "failed" => "失败".into(),
        "warning" => "需关注".into(),
        _ => "等待中".into(),
    };
    let tag = if t.source.is_empty() {
        String::new()
    } else {
        format!("[{}] ", t.source)
    };
    format!("{dot} {tag}{}  ·  {st}", clip(&t.title, 30))
}

fn build_menu(app: &AppHandle, cfg: &Value, tasks: &[crate::mcp::McpTask]) -> tauri::Result<Menu<tauri::Wry>> {
    let en = crate::is_en(cfg);
    let mode = display_mode(cfg);
    let menu = Menu::new(app)?;

    let active_n = tasks
        .iter()
        .filter(|t| matches!(t.state.as_str(), "running" | "pending" | "warning"))
        .count();
    let done_n = tasks.iter().filter(|t| t.state == "done").count();
    let header_text = if tasks.is_empty() {
        if en { "MCP Tasks (None)".into() } else { "MCP 任务（暂无）".into() }
    } else if en {
        format!("MCP Tasks · {active_n} active · {done_n} done")
    } else {
        format!("MCP 任务 · 进行中 {active_n} · 已完成 {done_n}")
    };
    let header = MenuItem::with_id(app, "hdr", &header_text, false, None::<&str>)?;
    menu.append(&header)?;

    for t in tasks.iter().take(10) {
        let item = MenuItem::with_id(
            app,
            format!("task:{}", t.id),
            task_menu_label(t),
            true,
            None::<&str>,
        )?;
        menu.append(&item)?;
    }

    if !tasks.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        let refresh_all = MenuItem::with_id(
            app,
            "mcp-refresh-all",
            if en { "Refresh All MCP Tasks" } else { "刷新全部 MCP 任务" },
            true,
            None::<&str>,
        )?;
        menu.append(&refresh_all)?;
        if done_n > 0 {
            let clear_done = MenuItem::with_id(
                app,
                "mcp-clear-done",
                if en { "Clear Completed Tasks" } else { "清空已完成任务" },
                true,
                None::<&str>,
            )?;
            menu.append(&clear_done)?;
        }
    }

    menu.append(&PredefinedMenuItem::separator(app)?)?;
    let dnd_on = crate::config::is_dnd(cfg);
    let m_dnd = MenuItem::with_id(
        app,
        "toggle-dnd",
        format!(
            "{}{}",
            if dnd_on { "✓ " } else { "    " },
            if en {
                if dnd_on { "Do Not Disturb (Muted)" } else { "Do Not Disturb" }
            } else if dnd_on {
                "勿扰模式（已静音）"
            } else {
                "勿扰模式（关闭提醒）"
            }
        ),
        true,
        None::<&str>,
    )?;
    menu.append(&m_dnd)?;

    menu.append(&PredefinedMenuItem::separator(app)?)?;
    let mark = |m: &str| if mode == m { "✓ " } else { "    " };
    let m_bar = MenuItem::with_id(
        app,
        "mode:menubar",
        format!("{}{}", mark("menubar"), if en { "Menu Bar Only" } else { "仅系统状态栏" }),
        true,
        None::<&str>,
    )?;
    let m_island = MenuItem::with_id(
        app,
        "mode:island",
        format!("{}{}", mark("island"), if en { "Island Only" } else { "仅灵动岛" }),
        true,
        None::<&str>,
    )?;
    let m_both = MenuItem::with_id(
        app,
        "mode:both",
        format!("{}{}", mark("both"), if en { "Menu Bar + Island" } else { "状态栏 + 灵动岛" }),
        true,
        None::<&str>,
    )?;
    menu.append(&m_bar)?;
    menu.append(&m_island)?;
    menu.append(&m_both)?;

    menu.append(&PredefinedMenuItem::separator(app)?)?;
    let settings = MenuItem::with_id(
        app,
        "settings",
        if en { "Settings…" } else { "设置…" },
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        if en { "Quit NotchDeck" } else { "退出 NotchDeck" },
        true,
        None::<&str>,
    )?;
    menu.append(&settings)?;
    menu.append(&quit)?;
    Ok(menu)
}

/// Apply the current displayMode to the floating island window visibility and tray title/menu.
pub fn apply_display_mode(app: &AppHandle, cfg: &Value) {
    let mode = display_mode(cfg);
    POPOVER_OPEN.store(false, Ordering::SeqCst);
    let _ = app.emit_to("main", "popover-mode", false);
    if let Some(w) = app.get_webview_window("main") {
        if mode == "menubar" {
            let _ = w.hide();
        } else {
            let _ = w.show();
            crate::raise_above_menubar(&w);
        }
    }
    refresh(app);
}

#[cfg(target_os = "macos")]
fn set_fixed_bar_width(tray: &tauri::tray::TrayIcon, fixed_width: Option<f64>) {
    let _ = tray.with_inner_tray_icon(move |inner| {
        if let Some(item) = inner.ns_status_item() {
            let ptr = &*item as *const _ as *const objc2::runtime::AnyObject;
            // -1.0 is NSVariableStatusItemLength (icon-only compact width)
            let len: f64 = fixed_width.unwrap_or(-1.0);
            unsafe {
                let _: () = objc2::msg_send![ptr, setLength: len];
                let btn: *const objc2::runtime::AnyObject = objc2::msg_send![ptr, button];
                if !btn.is_null() {
                    let cell: *const objc2::runtime::AnyObject = objc2::msg_send![btn, cell];
                    if !cell.is_null() {
                        // Force single-line rendering with tail truncation (NSLineBreakByTruncatingTail = 4)
                        let _: () = objc2::msg_send![cell, setUsesSingleLineMode: true];
                        let _: () = objc2::msg_send![cell, setWraps: false];
                        let _: () = objc2::msg_send![cell, setLineBreakMode: 4usize];
                    }
                }
            }
        }
    });
}

fn apply_title(app: &AppHandle, title: &str) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    {
        let mut st = ticker().lock().unwrap();
        if st.last_title == title {
            return;
        }
        st.last_title = title.to_string();
    }
    #[cfg(target_os = "macos")]
    {
        set_fixed_bar_width(&tray, if title.is_empty() { None } else { Some(186.0) });
        let _ = tray.set_title(if title.is_empty() { None } else { Some(title) });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = tray.set_tooltip(Some(if title.is_empty() { "NotchDeck" } else { title }));
}

/// Rebuild the tray title and dropdown menu from the latest config and MCP tasks.
pub fn refresh(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
    let tasks = crate::mcp::tasks();
    let title = bar_title(&cfg, &tasks, true);
    apply_title(app, &title);
    if let Ok(menu) = build_menu(app, &cfg, &tasks) {
        let _ = tray.set_menu(Some(menu));
    }
}

fn start_ticker_loop(app: AppHandle) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(4));
        let cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
        if display_mode(&cfg) == "island" {
            continue;
        }
        {
            let mut st = ticker().lock().unwrap();
            st.tick = st.tick.wrapping_add(1);
        }
        let tasks = crate::mcp::tasks();
        let title = bar_title(&cfg, &tasks, false);
        apply_title(&app, &title);
    });
}

fn switch_mode(app: &AppHandle, mode: &str) {
    let mut cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
    cfg["displayMode"] = Value::String(mode.to_string());
    let _ = crate::config::save(&cfg);
    *app.state::<crate::AppState>().config.lock().unwrap() = cfg.clone();
    let _ = app.emit("config-changed", cfg.clone());
    apply_display_mode(app, &cfg);
}

pub fn init(app: &AppHandle) -> tauri::Result<()> {
    let cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
    let tasks = crate::mcp::tasks();
    let menu = build_menu(app, &cfg, &tasks)?;
    let title = bar_title(&cfg, &tasks, true);

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .icon(app.default_window_icon().unwrap().clone())
        .tooltip("NotchDeck（左键展开面板 · 右键菜单）")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_popover(tray.app_handle());
            }
        })
        .on_menu_event(|app, e| {
            let id = e.id.as_ref();
            if id == "settings" {
                let _ = crate::open_settings_window(app);
            } else if id == "quit" {
                app.exit(0);
            } else if id == "mcp-clear-done" {
                crate::mcp::clear_completed(app, false);
            } else if id == "mcp-refresh-all" {
                let h = app.clone();
                std::thread::spawn(move || {
                    for t in crate::mcp::tasks() {
                        let _ = crate::mcp::refresh_task(&h, &t.id);
                    }
                });
            } else if id == "toggle-dnd" {
                let cur = crate::config::is_dnd(&app.state::<crate::AppState>().config.lock().unwrap());
                crate::config::set_dnd(app, !cur, 0);
            } else if let Some(mode) = id.strip_prefix("mode:") {
                switch_mode(app, mode);
            } else if let Some(task_id) = id.strip_prefix("task:") {
                if let Some(t) = crate::mcp::tasks().into_iter().find(|x| x.id == task_id) {
                    if !t.url.is_empty() {
                        let _ = crate::open_url_internal(&t.url);
                    } else {
                        let _ = app.emit("notchdeck-open-mcp", ());
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            crate::raise_above_menubar(&w);
                        }
                    }
                }
            }
        });
    #[cfg(target_os = "macos")]
    if !title.is_empty() {
        builder = builder.title(&title);
    }
    let built = builder.build(app)?;
    #[cfg(target_os = "macos")]
    set_fixed_bar_width(&built, if title.is_empty() { None } else { Some(186.0) });
    start_ticker_loop(app.clone());
    Ok(())
}
