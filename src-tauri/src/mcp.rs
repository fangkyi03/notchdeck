//! Built-in MCP (Model Context Protocol) Streamable HTTP server.
//!
//! Exposes a local JSON-RPC 2.0 endpoint on `127.0.0.1:<port>/mcp` so IDEs and
//! AI agents (Antigravity, Claude Code, Cursor, etc.) can push live task
//! progress, step checklists, alerts, and AI quota updates straight to the
//! NotchDeck island.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

const STORE_KEY: &str = "mcp-tasks";
const MAX_TASKS: usize = 200;
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct TaskStep {
    pub label: String,
    /// "pending" | "running" | "done" | "failed" | "skipped"
    #[serde(default = "default_pending")]
    pub status: String,
    #[serde(default)]
    pub detail: String,
}

fn default_pending() -> String {
    "pending".into()
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct McpTask {
    pub id: String,
    #[serde(default)]
    pub source: String,
    pub title: String,
    /// "running" | "done" | "failed" | "pending" | "warning"
    pub state: String,
    #[serde(default)]
    pub progress: Option<f64>,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub refresh_cmd: String,
    #[serde(default)]
    pub steps: Vec<TaskStep>,
    pub started: i64,
    pub updated: i64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct McpStatus {
    pub running: bool,
    pub port: u16,
    pub url: String,
    pub error: Option<String>,
}

static TASKS: Mutex<Vec<McpTask>> = Mutex::new(Vec::new());
static STATUS: Mutex<McpStatus> = Mutex::new(McpStatus {
    running: false,
    port: 17865,
    url: String::new(),
    error: None,
});
static GENERATION: AtomicU64 = AtomicU64::new(0);
static MR_LAST_REMIND: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);
const MR_OVERDUE_SECS: i64 = 5 * 60;
const MR_REMIND_INTERVAL_SECS: i64 = 5 * 60;

fn is_git_mr_task(t: &McpTask) -> bool {
    let s = t.source.to_lowercase();
    t.url.contains("/-/merge_requests/")
        || s.contains("gitlab")
        || s.contains("github")
        || s == "git"
        || s == "mr"
        || s == "pr"
}

fn clear_mr_remind(id: &str) {
    if let Ok(mut guard) = MR_LAST_REMIND.lock() {
        if let Some(map) = guard.as_mut() {
            map.remove(id);
        }
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// Emit an in-island Dynamic Island toast card + sound + OS notification.
fn emit_toast(app: &AppHandle, title: &str, message: &str, url: &str) {
    let cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
    if crate::config::is_dnd(&cfg) {
        return;
    }
    let menubar_only = crate::tray::display_mode(&cfg) == "menubar";
    if !menubar_only {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.show();
        }
    }
    let payload = json!({
        "id": format!("t-{}", now()),
        "title": clip(title, 60),
        "message": clip(message, 160),
        "url": url.trim(),
    });
    let _ = app.emit("mcp-toast", payload);
    #[cfg(target_os = "macos")]
    std::thread::spawn(|| {
        let _ = std::process::Command::new("afplay")
            .arg("/System/Library/Sounds/Glass.aiff")
            .output();
    });
    send_system_notification(title, message, url);
}
/// On macOS, prefers an installed UNUserNotificationCenter alert app (which pops up on screen
/// and supports click-to-open URL) over `osascript` (which often lands silently in Notification Center).
fn send_system_notification(title: &str, body: &str, url: &str) {
    #[cfg(target_os = "macos")]
    {
        let title_s = clip(title, 60);
        let body_s = clip(body, 160);
        let url_s = url.trim().to_string();
        std::thread::spawn(move || {
            if let Some(home) = dirs::home_dir() {
                for name in ["NotchDeck提醒.app", "Jenkins提醒.app"] {
                    let app_path = home.join("Applications").join(name);
                    if app_path.exists() {
                        let _ = std::process::Command::new("open")
                            .args(["-n", "-a", &app_path.to_string_lossy(), "--args", &title_s, &body_s, &url_s, "default"])
                            .output();
                        return;
                    }
                }
            }
            let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ");
            let script = format!(
                "display notification \"{}\" with title \"{}\" sound name \"Glass\"",
                esc(&body_s),
                esc(&title_s),
            );
            let _ = std::process::Command::new("osascript").args(["-e", &script]).output();
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (title, body, url);
    }
}

fn normalize_state(s: &str) -> String {
    match s.trim().to_lowercase().as_str() {
        "running" | "in_progress" | "building" | "active" => "running",
        "done" | "success" | "completed" | "finished" | "ok" => "done",
        "failed" | "failure" | "error" | "aborted" => "failed",
        "warning" | "warn" | "unstable" => "warning",
        "pending" | "queued" | "waiting" | "idle" => "pending",
        _ => "running",
    }
    .into()
}

fn normalize_step_status(s: &str) -> String {
    match s.trim().to_lowercase().as_str() {
        "running" | "in_progress" | "active" => "running",
        "done" | "success" | "completed" | "ok" => "done",
        "failed" | "failure" | "error" => "failed",
        "skipped" | "skip" => "skipped",
        _ => "pending",
    }
    .into()
}

fn save_tasks(list: &[McpTask]) {
    if let Ok(v) = serde_json::to_value(list) {
        let dir = crate::extras::data_dir();
        let main_p = dir.join(format!("{STORE_KEY}.json"));
        let bak_p = dir.join(format!("{STORE_KEY}.json.bak"));
        if main_p.exists() && !list.is_empty() {
            let _ = std::fs::copy(&main_p, &bak_p);
        }
        let _ = crate::extras::store_set(STORE_KEY, &v);
    }
}

fn sort_tasks(list: &mut Vec<McpTask>) {
    list.sort_by_key(|t| {
        let rank = match t.state.as_str() {
            "running" => 0,
            "pending" => 1,
            "warning" => 2,
            "failed" => 3,
            _ => 4,
        };
        (rank, -t.updated)
    });
    if list.len() > MAX_TASKS {
        list.truncate(MAX_TASKS);
    }
}

pub fn load_persisted() {
    let v = crate::extras::store_get(STORE_KEY);
    let parsed = serde_json::from_value::<Vec<McpTask>>(v).ok().filter(|l| !l.is_empty());
    let list = parsed.or_else(|| {
        let bak = crate::extras::data_dir().join(format!("{STORE_KEY}.json.bak"));
        std::fs::read_to_string(bak)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<McpTask>>(&s).ok())
    });
    if let Some(mut list) = list {
        sort_tasks(&mut list);
        *TASKS.lock().unwrap() = list;
    }
}

pub fn tasks() -> Vec<McpTask> {
    TASKS.lock().unwrap().clone()
}

pub fn status() -> McpStatus {
    STATUS.lock().unwrap().clone()
}

fn emit_tasks(app: &AppHandle, list: &[McpTask]) {
    let _ = app.emit("mcp-tasks-changed", list);
    crate::tray::refresh(app);
}

pub fn remove_task_by_id(app: &AppHandle, id: &str) -> bool {
    let mut guard = TASKS.lock().unwrap();
    let before = guard.len();
    guard.retain(|t| t.id != id);
    let removed = guard.len() != before;
    if removed {
        clear_mr_remind(id);
        let list = guard.clone();
        drop(guard);
        save_tasks(&list);
        emit_tasks(app, &list);
    }
    removed
}

fn read_jenkins_creds() -> Option<(String, String)> {
    let p = dirs::home_dir()?.join(".config/jenkins/credentials");
    let text = std::fs::read_to_string(p).ok()?;
    let (mut user, mut tok) = (String::new(), String::new());
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("JENKINS_USER=") {
            user = v.trim_matches(['"', '\'']).to_string();
        } else if let Some(v) = line.strip_prefix("JENKINS_TOKEN=") {
            tok = v.trim_matches(['"', '\'']).to_string();
        }
    }
    (!user.is_empty() && !tok.is_empty()).then_some((user, tok))
}

fn refresh_jenkins_url(app: &AppHandle, task: &McpTask) -> Result<(), String> {
    // Expect URL like http(s)://host/job/<job>/<number>[/console]
    let trimmed = task.url.trim_end_matches('/');
    let base_build = trimmed
        .strip_suffix("/console")
        .or_else(|| trimmed.strip_suffix("/consoleFull"))
        .unwrap_or(trimmed);
    let api_url = format!("{base_build}/api/json?tree=building,result,duration,timestamp,estimatedDuration");
    let mut req = crate::net::agent(Duration::from_secs(10)).get(&api_url);
    if let Some((u, t)) = read_jenkins_creds() {
        use base64::Engine;
        let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{t}")));
        req = req.set("Authorization", &auth);
    }
    let v: Value = req
        .call()
        .map_err(|e| format!("Jenkins 请求失败：{e}"))?
        .into_json()
        .map_err(|_| "Jenkins 返回的不是 JSON".to_string())?;
    let building = v.get("building").and_then(|x| x.as_bool()).unwrap_or(false);
    let result = v.get("result").and_then(|x| x.as_str()).unwrap_or("").to_uppercase();
    let ts_sec = v.get("timestamp").and_then(|x| x.as_i64()).unwrap_or(0) / 1000;
    let dur_sec = v.get("duration").and_then(|x| x.as_i64()).unwrap_or(0) / 1000;
    let est_sec = v.get("estimatedDuration").and_then(|x| x.as_i64()).unwrap_or(0) / 1000;

    let (new_state, pct, detail) = if building {
        let elapsed = if ts_sec > 0 { (now() - ts_sec).max(0) } else { 0 };
        let p = if est_sec > 0 { ((elapsed as f64 / est_sec as f64) * 100.0).clamp(10.0, 95.0) } else { 50.0 };
        ("running".to_string(), Some(p), format!("构建中 · 已耗时 {elapsed}s"))
    } else if result == "SUCCESS" {
        ("done".to_string(), Some(100.0), format!("构建成功 · 总耗时 {dur_sec}s"))
    } else if !result.is_empty() {
        ("failed".to_string(), Some(100.0), format!("结果：{result} · 耗时 {dur_sec}s"))
    } else {
        (task.state.clone(), task.progress, task.detail.clone())
    };

    let mut alert_msg: Option<String> = None;
    let list = {
        let mut guard = TASKS.lock().unwrap();
        if let Some(t) = guard.iter_mut().find(|x| x.id == task.id) {
            let prev = t.state.clone();
            let prev_detail = t.detail.clone();
            let prev_pct = t.progress;
            t.state = new_state.clone();
            t.progress = pct;
            t.detail = detail.clone();
            if new_state == "done" {
                for s in &mut t.steps {
                    if s.status != "done" && s.status != "skipped" {
                        s.status = "done".into();
                        if s.detail.contains("停滞") {
                            s.detail = format!("{dur_sec}s");
                        }
                    }
                }
            } else if new_state == "failed" {
                for s in &mut t.steps {
                    if s.status == "running" {
                        s.status = "failed".into();
                        s.detail = result.clone();
                    }
                }
            } else if new_state == "running" {
                for s in &mut t.steps {
                    if s.status == "running" {
                        s.detail = detail.clone();
                    }
                }
            }
            if prev != new_state || prev_detail != t.detail || prev_pct != t.progress {
                t.updated = now();
            }
            if prev != new_state && (new_state == "done" || new_state == "failed") {
                alert_msg = Some(format!("{} {}", if new_state == "done" { "✅" } else { "❌" }, t.title));
            }
        }
        sort_tasks(&mut guard);
        guard.clone()
    };
    save_tasks(&list);
    emit_tasks(app, &list);
    if let Some(msg) = alert_msg {
        let task_alerts = app.state::<crate::AppState>().config.lock().unwrap().get("taskAlerts").and_then(|v| v.as_bool()).unwrap_or(true);
        if task_alerts {
            emit_toast(app, "NotchDeck 任务完成", &msg, &task.url);
        }
    }
    Ok(())
}

/// Spawn a background poller inside NotchDeck so active MCP tasks with `refresh_cmd`,
/// plugin `refreshRules`, or Jenkins URLs stay fresh automatically every 20 seconds.
pub fn spawn_poller(app: AppHandle) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(20));
            let active_ids: Vec<String> = TASKS
                .lock()
                .unwrap()
                .iter()
                .filter(|t| {
                    matches!(t.state.as_str(), "running" | "pending" | "warning")
                        && (!t.refresh_cmd.trim().is_empty()
                            || t.url.contains("/-/merge_requests/")
                            || t.url.contains("/job/"))
                })
                .map(|t| t.id.clone())
                .collect();
            for id in active_ids {
                let _ = refresh_task(&app, &id);
            }
            check_overdue_git_mrs(&app);
        }
    });
}

/// Directly poll GitLab MR state via REST API so MR merge/close is detected from GitLab itself.
fn refresh_gitlab_mr_url(app: &AppHandle, task: &McpTask) -> Result<(), String> {
    let (host, proj, iid) =
        parse_gitlab_mr_url(&task.url).ok_or_else(|| "不是有效的 GitLab MR 链接".to_string())?;
    let token = gitlab_token().ok_or_else(|| "未找到 GITLAB_TOKEN".to_string())?;
    let api_url = format!(
        "{host}/api/v4/projects/{}/merge_requests/{iid}",
        url_encode_project(&proj)
    );

    let v: Value = {
        #[cfg(not(windows))]
        {
            let out = std::process::Command::new("curl")
                .args([
                    "-sk",
                    "--max-time",
                    "10",
                    "-H",
                    &format!("PRIVATE-TOKEN: {token}"),
                    &api_url,
                ])
                .output()
                .map_err(|e| format!("GitLab MR 查询失败：{e}"))?;
            if !out.status.success() {
                return Err("GitLab MR 查询失败".into());
            }
            serde_json::from_slice(&out.stdout).map_err(|_| "GitLab 返回的不是 JSON".to_string())?
        }
        #[cfg(windows)]
        {
            crate::net::agent(Duration::from_secs(10))
                .get(&api_url)
                .set("PRIVATE-TOKEN", &token)
                .call()
                .map_err(|e| format!("GitLab MR 查询失败：{e}"))?
                .into_json()
                .map_err(|_| "GitLab 返回的不是 JSON".to_string())?
        }
    };

    let mr_state = v.get("state").and_then(|x| x.as_str()).unwrap_or("").to_lowercase();
    let has_conflicts = v.get("has_conflicts").and_then(|x| x.as_bool()).unwrap_or(false);

    let mut changed = false;
    let list = {
        let mut guard = TASKS.lock().unwrap();
        if let Some(t) = guard.iter_mut().find(|x| x.id == task.id) {
            if mr_state == "merged" || mr_state == "closed" {
                let label = if mr_state == "merged" { "已合并" } else { "已关闭" };
                if t.state != "done" || !t.detail.contains(label) {
                    t.state = "done".into();
                    t.progress = Some(100.0);
                    t.detail = label.into();
                    t.updated = now();
                    changed = true;
                }
                clear_mr_remind(&t.id);
            } else if mr_state == "opened" && has_conflicts && !t.detail.contains("冲突") {
                t.state = "warning".into();
                t.detail = "存在合并冲突".into();
                t.updated = now();
                changed = true;
            }
        }
        if changed {
            sort_tasks(&mut guard);
        }
        guard.clone()
    };

    if changed {
        save_tasks(&list);
        emit_tasks(app, &list);
    }
    Ok(())
}

/// Check all active Git MR tasks: if unmerged for >= 5 minutes, highlight (state=warning)
/// and send periodic reminders every 5 minutes until merged/closed/deleted.
fn check_overdue_git_mrs(app: &AppHandle) {
    let ts = now();
    let snapshot = tasks();
    let active_ids: std::collections::HashSet<String> = snapshot
        .iter()
        .filter(|t| is_git_mr_task(t) && matches!(t.state.as_str(), "running" | "pending" | "warning"))
        .map(|t| t.id.clone())
        .collect();

    // Prune reminder state for tasks that were merged, closed, or manually deleted
    if let Ok(mut guard) = MR_LAST_REMIND.lock() {
        if let Some(map) = guard.as_mut() {
            map.retain(|k, _| active_ids.contains(k));
        }
    }

    let mut to_remind: Vec<(String, String, i64)> = Vec::new();
    let mut state_changed = false;

    let list = {
        let mut guard = TASKS.lock().unwrap();
        for t in guard.iter_mut() {
            if !is_git_mr_task(t) || !matches!(t.state.as_str(), "running" | "pending" | "warning") {
                continue;
            }
            if t.started <= 0 {
                continue;
            }
            let elapsed = ts - t.started;
            if elapsed < MR_OVERDUE_SECS {
                continue;
            }
            let wait_mins = elapsed / 60;
            if t.state != "warning" {
                t.state = "warning".into();
                t.updated = ts;
                state_changed = true;
            }
            let should_notify = {
                let mut rguard = MR_LAST_REMIND.lock().unwrap();
                let map = rguard.get_or_insert_with(HashMap::new);
                let last = map.get(&t.id).copied().unwrap_or(0);
                if last == 0 || ts - last >= MR_REMIND_INTERVAL_SECS {
                    map.insert(t.id.clone(), ts);
                    true
                } else {
                    false
                }
            };
            if should_notify {
                to_remind.push((t.title.clone(), t.url.clone(), wait_mins));
            }
        }
        if state_changed {
            sort_tasks(&mut guard);
        }
        guard.clone()
    };

    if state_changed {
        save_tasks(&list);
        emit_tasks(app, &list);
    }

    for (title, url, wait_mins) in to_remind {
        let msg = format!("{title}（已超过 {wait_mins} 分钟未合并）");
        emit_toast(app, "⏰ Git MR 超时未合并", &msg, &url);
    }
}

/// Silently mark a task done locally (used by plugins with `preMarkDone: true` to prevent poller races).
pub fn mark_task_done_silently(app: &AppHandle, id: &str) {
    clear_mr_remind(id);
    let mut guard = TASKS.lock().unwrap();
    if let Some(t) = guard.iter_mut().find(|x| x.id == id) {
        t.state = "done".into();
        t.progress = Some(100.0);
        t.updated = now();
    }
    let list = guard.clone();
    drop(guard);
    save_tasks(&list);
    emit_tasks(app, &list);
}

fn gitlab_token() -> Option<String> {
    if let Ok(t) = std::env::var("GITLAB_TOKEN") {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return Some(t);
        }
    }
    #[cfg(not(windows))]
    {
        // GUI apps on macOS start with a minimal env; check login shell first, then parse rc files (~/.zshrc etc.)
        if let Ok(out) = std::process::Command::new("/bin/zsh")
            .args(["-lc", "printf %s \"$GITLAB_TOKEN\""])
            .output()
        {
            if out.status.success() {
                let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
        if let Some(home) = dirs::home_dir() {
            for rc in [".zshrc", ".zprofile", ".zshenv", ".bash_profile", ".bashrc"] {
                if let Ok(text) = std::fs::read_to_string(home.join(rc)) {
                    for line in text.lines() {
                        let l = line.trim();
                        if l.starts_with('#') {
                            continue;
                        }
                        let rest = l.strip_prefix("export ").unwrap_or(l).trim();
                        if let Some(val) = rest.strip_prefix("GITLAB_TOKEN=") {
                            let val = val.split('#').next().unwrap_or("").trim().trim_matches(['"', '\'']);
                            if !val.is_empty() {
                                return Some(val.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn parse_gitlab_mr_url(url: &str) -> Option<(String, String, String)> {
    let u = url.trim();
    let (scheme_end, rest) = if let Some(r) = u.strip_prefix("https://") {
        ("https://", r)
    } else if let Some(r) = u.strip_prefix("http://") {
        ("http://", r)
    } else {
        return None;
    };
    let slash = rest.find('/')?;
    let host = format!("{scheme_end}{}", &rest[..slash]);
    let path = &rest[slash + 1..];
    let (proj, after) = path.split_once("/-/merge_requests/")?;
    let iid: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if proj.is_empty() || iid.is_empty() {
        return None;
    }
    Some((host, proj.to_string(), iid))
}

fn url_encode_project(p: &str) -> String {
    p.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// Merge a GitLab Merge Request directly from NotchDeck via GitLab REST API, then refresh the task.
pub fn merge_gitlab_mr(app: &AppHandle, id: &str) -> Result<Vec<McpTask>, String> {
    let task = TASKS
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == id)
        .cloned()
        .ok_or_else(|| format!("未找到任务：{id}"))?;

    let (host, proj, iid) =
        parse_gitlab_mr_url(&task.url).ok_or_else(|| "该任务不是有效的 GitLab MR 链接".to_string())?;
    let token = gitlab_token().ok_or_else(|| "未找到 GITLAB_TOKEN 环境变量".to_string())?;
    let api_url = format!(
        "{host}/api/v4/projects/{}/merge_requests/{iid}/merge",
        url_encode_project(&proj)
    );

    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("curl")
            .args([
                "-sk",
                "--max-time",
                "15",
                "-X",
                "PUT",
                "-w",
                "\n%{http_code}",
                "-H",
                &format!("PRIVATE-TOKEN: {token}"),
                &api_url,
            ])
            .output()
            .map_err(|e| format!("合并请求失败：{e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let (body, code_str) = text.rsplit_once('\n').unwrap_or((&text, ""));
        let code: u16 = code_str.trim().parse().unwrap_or(0);
        if !(200..300).contains(&code) {
            let reason = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(String::from))
                .unwrap_or_else(|| clip(body, 100));
            return Err(match code {
                405 | 406 | 422 => format!("无法合并（HTTP {code}）：{reason}"),
                401 | 403 => format!("没有合并权限（HTTP {code}）：{reason}"),
                _ => format!("合并失败（HTTP {code}）：{reason}"),
            });
        }
    }

    #[cfg(windows)]
    {
        crate::net::agent(Duration::from_secs(15))
            .put(&api_url)
            .set("PRIVATE-TOKEN", &token)
            .call()
            .map_err(|e| format!("合并失败：{e}"))?;
    }

    mark_task_done_silently(app, id);
    refresh_task_inner(app, id, true)
}

/// Manually refresh a single MCP task (via `refresh_cmd`, enabled plugin `refreshRules`, or Jenkins API).
pub fn refresh_task(app: &AppHandle, id: &str) -> Result<Vec<McpTask>, String> {
    refresh_task_inner(app, id, false)
}

fn refresh_task_inner(app: &AppHandle, id: &str, silent: bool) -> Result<Vec<McpTask>, String> {
    let task = TASKS
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == id)
        .cloned()
        .ok_or_else(|| format!("未找到任务：{id}"))?;

    if !task.refresh_cmd.trim().is_empty() {
        let out = std::process::Command::new("/bin/zsh")
            .args(["-lc", &task.refresh_cmd])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(clip(&String::from_utf8_lossy(&out.stderr), 120));
        }
    } else if let Some(res) = crate::plugins::try_refresh_task(&task, silent) {
        res?;
    } else if task.url.contains("/-/merge_requests/") {
        refresh_gitlab_mr_url(app, &task)?;
    } else if task.url.contains("/job/") {
        refresh_jenkins_url(app, &task)?;
    }

    let list = tasks();
    let _ = app.emit("mcp-tasks-changed", &list);
    Ok(list)
}

pub fn clear_completed(app: &AppHandle, all: bool) -> usize {
    let mut guard = TASKS.lock().unwrap();
    let before = guard.len();
    if all {
        guard.clear();
    } else {
        guard.retain(|t| t.state == "running" || t.state == "pending");
    }
    let removed = before - guard.len();
    if removed > 0 {
        let list = guard.clone();
        drop(guard);
        save_tasks(&list);
        emit_tasks(app, &list);
    }
    removed
}

/// Start or restart the MCP server according to `cfg["mcp"]`.
pub fn apply_config(app: &AppHandle, cfg: &Value) {
    let enabled = cfg.pointer("/mcp/enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    let port = cfg
        .pointer("/mcp/port")
        .and_then(|v| v.as_u64())
        .map(|p| p.clamp(1024, 65535) as u16)
        .unwrap_or(17865);

    {
        let st = STATUS.lock().unwrap();
        if enabled && st.running && st.port == port {
            return;
        }
        if !enabled && !st.running && st.error.is_none() {
            return;
        }
    }

    let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    if !enabled {
        let st = McpStatus {
            running: false,
            port,
            url: format!("http://127.0.0.1:{port}/mcp"),
            error: None,
        };
        *STATUS.lock().unwrap() = st.clone();
        let _ = app.emit("mcp-status-changed", st);
        return;
    }

    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            let st = McpStatus {
                running: false,
                port,
                url: format!("http://127.0.0.1:{port}/mcp"),
                error: Some(format!("端口 {port} 监听失败：{e}")),
            };
            *STATUS.lock().unwrap() = st.clone();
            let _ = app.emit("mcp-status-changed", st);
            return;
        }
    };
    let _ = listener.set_nonblocking(true);

    let st = McpStatus {
        running: true,
        port,
        url: format!("http://127.0.0.1:{port}/mcp"),
        error: None,
    };
    *STATUS.lock().unwrap() = st.clone();
    let _ = app.emit("mcp-status-changed", st);

    let app_handle = app.clone();
    std::thread::spawn(move || {
        while GENERATION.load(Ordering::SeqCst) == gen {
            match listener.accept() {
                Ok((stream, _)) => {
                    let h = app_handle.clone();
                    std::thread::spawn(move || handle_connection(stream, &h));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(60));
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    });
}

/* ----------------------------- HTTP layer ----------------------------- */

struct HttpReq {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_chunked<R: BufRead>(reader: &mut R) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let size_str = line.trim().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
        if size == 0 {
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer);
            break;
        }
        if out.len() + size > MAX_BODY_BYTES {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "body too large"));
        }
        let mut chunk = vec![0u8; size];
        reader.read_exact(&mut chunk)?;
        out.extend_from_slice(&chunk);
        let mut crlf = [0u8; 2];
        let _ = reader.read_exact(&mut crlf);
    }
    Ok(out)
}

fn read_http_request(stream: &TcpStream) -> Option<HttpReq> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).ok()? == 0 {
        return None;
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let raw_path = parts.next()?.to_string();
    let path = raw_path.split('?').next().unwrap_or(&raw_path).to_string();

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        read_chunked(&mut reader).ok()?
    } else if let Some(len) = headers.get("content-length").and_then(|v| v.parse::<usize>().ok()) {
        if len > MAX_BODY_BYTES {
            return None;
        }
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).ok()?;
        buf
    } else {
        Vec::new()
    };

    Some(HttpReq { method, path, headers, body })
}

fn write_response(stream: &mut TcpStream, status: &str, content_type: Option<&str>, extra_headers: &[(&str, &str)], body: &[u8]) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Accept, Mcp-Session-Id, MCP-Protocol-Version\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn handle_connection(mut stream: TcpStream, app: &AppHandle) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Some(req) = read_http_request(&stream) else {
        return;
    };

    if req.method == "OPTIONS" {
        write_response(&mut stream, "204 No Content", None, &[], &[]);
        return;
    }

    if req.method == "GET" && req.path == "/health" {
        let payload = json!({
            "ok": true,
            "app": "notchdeck",
            "version": env!("CARGO_PKG_VERSION"),
            "tasks": TASKS.lock().unwrap().len(),
        });
        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
        write_response(&mut stream, "200 OK", Some("application/json"), &[], &bytes);
        return;
    }

    if req.path != "/mcp" && req.path != "/" {
        let bytes = br#"{"error":"Not found. Use POST /mcp"}"#;
        write_response(&mut stream, "404 Not Found", Some("application/json"), &[], bytes);
        return;
    }

    match req.method.as_str() {
        "DELETE" => {
            write_response(&mut stream, "204 No Content", None, &[], &[]);
        }
        "GET" => {
            // Streamable HTTP spec: return 405 if server does not offer an unsolicited SSE stream on GET.
            write_response(&mut stream, "405 Method Not Allowed", None, &[("Allow", "POST, DELETE, OPTIONS")], &[]);
        }
        "POST" => {
            let parsed: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => {
                    let err = json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32700, "message": format!("Parse error: {e}") }
                    });
                    let bytes = serde_json::to_vec(&err).unwrap_or_default();
                    write_response(&mut stream, "400 Bad Request", Some("application/json"), &[], &bytes);
                    return;
                }
            };

            let session_hdr = req
                .headers
                .get("mcp-session-id")
                .cloned()
                .unwrap_or_else(|| format!("nd-{}", now()));

            if let Some(arr) = parsed.as_array() {
                let mut responses = Vec::new();
                for item in arr {
                    if let Some(resp) = handle_rpc(item, app) {
                        responses.push(resp);
                    }
                }
                if responses.is_empty() {
                    write_response(&mut stream, "202 Accepted", None, &[("Mcp-Session-Id", &session_hdr)], &[]);
                } else {
                    let bytes = serde_json::to_vec(&responses).unwrap_or_default();
                    write_response(&mut stream, "200 OK", Some("application/json"), &[("Mcp-Session-Id", &session_hdr)], &bytes);
                }
            } else {
                match handle_rpc(&parsed, app) {
                    None => write_response(&mut stream, "202 Accepted", None, &[("Mcp-Session-Id", &session_hdr)], &[]),
                    Some(resp) => {
                        let bytes = serde_json::to_vec(&resp).unwrap_or_default();
                        write_response(&mut stream, "200 OK", Some("application/json"), &[("Mcp-Session-Id", &session_hdr)], &bytes);
                    }
                }
            }
        }
        _ => {
            write_response(&mut stream, "405 Method Not Allowed", None, &[("Allow", "POST, DELETE, OPTIONS")], &[]);
        }
    }
}

/* ----------------------------- MCP JSON-RPC ----------------------------- */

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

fn handle_rpc(req: &Value, app: &AppHandle) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    // Notifications (no id) must not receive a JSON-RPC response body.
    if id.is_none() {
        return None;
    }
    let id = id.unwrap();

    match method {
        "initialize" => {
            let client_ver = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2025-03-26");
            let ver = match client_ver {
                "2024-11-05" | "2025-03-26" | "2025-06-18" => client_ver,
                _ => "2025-03-26",
            };
            Some(rpc_ok(
                id,
                json!({
                    "protocolVersion": ver,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "notchdeck",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "NotchDeck is a macOS/Windows Dynamic Island overlay. Use upsert_task / update_task_step / remove_task to show live build progress (e.g. Jenkins) or multi-step task checklists (e.g. prototype analysis) on the notch island. Use notify for brief toast alerts, and get_quota / update_quota for AI quota display."
                }),
            ))
        }
        "ping" => Some(rpc_ok(id, json!({}))),
        "tools/list" => Some(rpc_ok(id, json!({ "tools": tools_schema() }))),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let res = call_tool(name, &args, app);
            match res {
                Ok(text) => Some(rpc_ok(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": false
                    }),
                )),
                Err(err) => Some(rpc_ok(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": err }],
                        "isError": true
                    }),
                )),
            }
        }
        _ => Some(rpc_err(id, -32601, format!("Method not found: {method}"))),
    }
}

fn tools_schema() -> Value {
    json!([
        {
            "name": "upsert_task",
            "description": "Create or update a task, build progress, or multi-step checklist displayed live on NotchDeck's island and Tasks page. Reusing the same `id` updates the existing task in place.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Unique task ID, e.g. 'ci-build-142' or 'task-1001'" },
                    "title": { "type": "string", "description": "Short task title shown on the island" },
                    "state": { "type": "string", "enum": ["running", "done", "failed", "pending", "warning"], "description": "Task state (default: running)" },
                    "source": { "type": "string", "description": "Optional short tag/source such as 'jenkins', 'prototype', 'deploy', 'mcp'" },
                    "progress": { "type": "number", "minimum": 0, "maximum": 100, "description": "Optional percentage 0-100. If omitted and steps are given, progress is computed automatically from completed steps." },
                    "detail": { "type": "string", "description": "Optional status summary, log snippet, or result text" },
                    "url": { "type": "string", "description": "Optional http(s) URL (e.g. Jenkins build link or prototype URL) clickable from NotchDeck" },
                    "refresh_cmd": { "type": "string", "description": "Optional shell command executed when the user clicks the manual refresh button on this task" },
                    "steps": {
                        "type": "array",
                        "description": "Optional checklist of sub-steps",
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "running", "done", "failed", "skipped"] },
                                "detail": { "type": "string" }
                            },
                            "required": ["label"]
                        }
                    },
                    "notify": { "type": "boolean", "description": "Show a brief alert banner on the collapsed island for this update" }
                },
                "required": ["id", "title"]
            }
        },
        {
            "name": "update_task_step",
            "description": "Update a single step inside an existing NotchDeck task by index (0-based) or matching label.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Task ID" },
                    "step_index": { "type": "integer", "minimum": 0, "description": "0-based step index (optional if label is provided)" },
                    "label": { "type": "string", "description": "Step label to match (or new label if adding/updating by index)" },
                    "status": { "type": "string", "enum": ["pending", "running", "done", "failed", "skipped"] },
                    "detail": { "type": "string", "description": "Optional step detail text" },
                    "task_state": { "type": "string", "enum": ["running", "done", "failed", "pending", "warning"], "description": "Optional new overall task state" }
                },
                "required": ["id", "status"]
            }
        },
        {
            "name": "remove_task",
            "description": "Remove a task from NotchDeck by id, or clear completed/all MCP tasks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Task ID to remove" },
                    "clear_completed": { "type": "boolean", "description": "Remove all non-running/non-pending tasks" },
                    "clear_all": { "type": "boolean", "description": "Remove all MCP tasks" }
                }
            }
        },
        {
            "name": "list_tasks",
            "description": "List current tasks shown in NotchDeck (MCP tasks, plus optionally Claude/Codex agent tasks and Jenkins builds).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_agents": { "type": "boolean", "description": "Include local Claude Code / Codex tasks (default: false)" },
                    "include_builds": { "type": "boolean", "description": "Include Jenkins builds configured in NotchDeck (default: false)" }
                }
            }
        },
        {
            "name": "notify",
            "description": "Flash a short notification banner on the collapsed NotchDeck island and send a native OS notification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "message": { "type": "string", "description": "Message to display on the island" },
                    "title": { "type": "string", "description": "Optional short prefix/title" },
                    "url": { "type": "string", "description": "Optional http(s) URL opened when clicking the system notification" }
                },
                "required": ["message"]
            }
        },
        {
            "name": "get_quota",
            "description": "Read current AI provider quotas from NotchDeck (Antigravity, Claude, Codex, etc.).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "force": { "type": "boolean", "description": "Force a fresh fetch (default: false)" }
                }
            }
        },
        {
            "name": "update_quota",
            "description": "Push or override quota readings for an AI provider (e.g. 'antigravity') in NotchDeck.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "provider": { "type": "string", "description": "Provider kind or id, e.g. 'antigravity'" },
                    "plan": { "type": "string", "description": "Optional plan badge text, e.g. 'Pro' or 'Ultra'" },
                    "quotas": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string" },
                                "percent": { "type": "number", "description": "Used percentage 0-100" },
                                "value": { "type": "string", "description": "Optional text value when no percentage" },
                                "reset_at": { "type": "integer", "description": "Optional unix timestamp (seconds)" },
                                "reset_text": { "type": "string", "description": "Optional reset label text" }
                            },
                            "required": ["title"]
                        }
                    }
                },
                "required": ["provider", "quotas"]
            }
        },
        {
            "name": "install_plugin",
            "description": "One-click install or update a NotchDeck local plugin (tabs, task actions, header actions, pollers, refresh rules). Immediately hot-reloads NotchDeck's MCP Tasks page to display the plugin's UI.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "manifest": {
                        "type": "object",
                        "description": "Plugin manifest JSON object (id, name, version, description, tabs, pollers, refreshRules, headerActions, taskActions)"
                    },
                    "files": {
                        "type": "object",
                        "description": "Optional map of relative helper script filenames (e.g. 'sync.py') to file contents written inside the plugin directory",
                        "additionalProperties": { "type": "string" }
                    },
                    "url": {
                        "type": "string",
                        "description": "Alternative to manifest: http(s) URL pointing to a plugin.json or { manifest, files } bundle"
                    }
                }
            }
        },
        {
            "name": "list_plugins",
            "description": "List all installed NotchDeck local plugins, their enabled state, tabs, actions, and directory paths.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "toggle_plugin",
            "description": "Enable or disable an installed NotchDeck plugin by id and hot-reload the UI.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Plugin id" },
                    "enabled": { "type": "boolean", "description": "true to enable, false to disable" }
                },
                "required": ["id", "enabled"]
            }
        },
        {
            "name": "remove_plugin",
            "description": "Uninstall a NotchDeck local plugin by id and hot-reload the UI.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Plugin id to remove" }
                },
                "required": ["id"]
            }
        }
    ])
}

fn call_tool(name: &str, args: &Value, app: &AppHandle) -> Result<String, String> {
    match name {
        "upsert_task" => {
            let id = args.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing required field: id")?;
            let title = args.get("title").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing required field: title")?;
            let state = args.get("state").and_then(|v| v.as_str()).map(normalize_state).unwrap_or_else(|| "running".into());
            let source = args.get("source").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let progress = args.get("progress").and_then(|v| v.as_f64()).map(|p| p.clamp(0.0, 100.0));
            let detail = args.get("detail").and_then(|v| v.as_str()).map(|s| clip(s, 4000));
            let url = args.get("url").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
            let refresh_cmd = args.get("refresh_cmd").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
            let steps: Option<Vec<TaskStep>> = args.get("steps").and_then(|v| v.as_array()).map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let label = item.get("label").and_then(|x| x.as_str())?.trim().to_string();
                        if label.is_empty() {
                            return None;
                        }
                        let status = item.get("status").and_then(|x| x.as_str()).map(normalize_step_status).unwrap_or_else(|| "pending".into());
                        let detail = item.get("detail").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
                        Some(TaskStep { label, status, detail })
                    })
                    .collect()
            });
            let notify = args.get("notify").and_then(|v| v.as_bool()).unwrap_or(false);
            let silent = args.get("silent").and_then(|v| v.as_bool()).unwrap_or(false);
            let ts = now();

            let mut alert_msg: Option<String> = None;
            let list = {
                let mut guard = TASKS.lock().unwrap();
                if let Some(existing) = guard.iter_mut().find(|t| t.id == id) {
                    let prev_state = existing.state.clone();
                    let prev_snapshot = existing.clone();
                    existing.title = clip(title, 120);
                    existing.state = state.clone();
                    if !source.is_empty() {
                        existing.source = clip(&source, 24);
                    }
                    if progress.is_some() {
                        existing.progress = progress;
                    }
                    if let Some(d) = detail {
                        existing.detail = d;
                    }
                    if let Some(u) = url {
                        existing.url = u;
                    }
                    if let Some(rc) = refresh_cmd {
                        existing.refresh_cmd = rc;
                    }
                    if let Some(s) = steps {
                        existing.steps = s;
                    }
                    if *existing != prev_snapshot {
                        existing.updated = ts;
                    }
                    if prev_state != state && (state == "done" || state == "failed") {
                        alert_msg = Some(format!("{} {}", if state == "done" { "✅" } else { "❌" }, existing.title));
                    }
                } else {
                    guard.push(McpTask {
                        id: id.to_string(),
                        source: clip(&source, 24),
                        title: clip(title, 120),
                        state: state.clone(),
                        progress,
                        detail: detail.unwrap_or_default(),
                        url: url.unwrap_or_default(),
                        refresh_cmd: refresh_cmd.unwrap_or_default(),
                        steps: steps.unwrap_or_default(),
                        started: ts,
                        updated: ts,
                    });
                }
                sort_tasks(&mut guard);
                guard.clone()
            };
            save_tasks(&list);
            let _ = app.emit("mcp-tasks-changed", &list);

            if !silent {
                if notify {
                    let msg = format!("{}{}", if state == "done" { "✅ " } else if state == "failed" { "❌ " } else { "" }, clip(title, 60));
                    let sub = if state == "done" { "任务已完成" } else if state == "failed" { "任务失败" } else { "任务进度更新" };
                    let u = list.iter().find(|t| t.id == id).map(|t| t.url.as_str()).unwrap_or("");
                    emit_toast(app, &msg, sub, u);
                } else if let Some(msg) = alert_msg {
                    let task_alerts = app.state::<crate::AppState>().config.lock().unwrap().get("taskAlerts").and_then(|v| v.as_bool()).unwrap_or(true);
                    if task_alerts {
                        let u = list.iter().find(|t| t.id == id).map(|t| t.url.as_str()).unwrap_or("");
                        emit_toast(app, "NotchDeck 任务完成", &msg, u);
                    }
                }
            }

            Ok(json!({ "ok": true, "id": id, "state": state, "total_tasks": list.len() }).to_string())
        }
        "update_task_step" => {
            let id = args.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing required field: id")?;
            let status = args.get("status").and_then(|v| v.as_str()).map(normalize_step_status).ok_or("Missing required field: status")?;
            let step_index = args.get("step_index").and_then(|v| v.as_u64()).map(|n| n as usize);
            let label = args.get("label").and_then(|v| v.as_str()).map(str::trim);
            let detail = args.get("detail").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
            let task_state = args.get("task_state").and_then(|v| v.as_str()).map(normalize_state);

            let mut auto_alert: Option<String> = None;
            let list = {
                let mut guard = TASKS.lock().unwrap();
                let task = guard.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("Task not found: {id}"))?;
                let prev_state = task.state.clone();
                let idx = if let Some(i) = step_index {
                    if i < task.steps.len() {
                        Some(i)
                    } else {
                        return Err(format!("step_index {i} out of range (len {})", task.steps.len()));
                    }
                } else if let Some(lbl) = label {
                    task.steps.iter().position(|s| s.label == lbl || s.label.contains(lbl))
                } else {
                    return Err("Provide either step_index or label".into());
                };

                if let Some(i) = idx {
                    task.steps[i].status = status;
                    if let Some(d) = detail {
                        task.steps[i].detail = d;
                    }
                    if let (Some(_), Some(lbl)) = (step_index, label) {
                        if !lbl.is_empty() {
                            task.steps[i].label = lbl.to_string();
                        }
                    }
                } else if let Some(lbl) = label {
                    task.steps.push(TaskStep {
                        label: lbl.to_string(),
                        status,
                        detail: detail.unwrap_or_default(),
                    });
                }

                if let Some(st) = task_state {
                    task.state = st;
                } else if !task.steps.is_empty() {
                    if task.steps.iter().any(|s| s.status == "failed") {
                        task.state = "failed".into();
                    } else if task.steps.iter().all(|s| s.status == "done" || s.status == "skipped") {
                        task.state = "done".into();
                    }
                }
                if prev_state != task.state && (task.state == "done" || task.state == "failed") {
                    auto_alert = Some(format!("{} {}", if task.state == "done" { "✅" } else { "❌" }, task.title));
                }
                task.updated = now();
                sort_tasks(&mut guard);
                guard.clone()
            };
            save_tasks(&list);
            let _ = app.emit("mcp-tasks-changed", &list);
            if let Some(msg) = auto_alert {
                let task_alerts = app.state::<crate::AppState>().config.lock().unwrap().get("taskAlerts").and_then(|v| v.as_bool()).unwrap_or(true);
                if task_alerts {
                    let u = list.iter().find(|t| t.id == id).map(|t| t.url.as_str()).unwrap_or("");
                    emit_toast(app, "NotchDeck 任务完成", &msg, u);
                }
            }
            Ok(json!({ "ok": true, "id": id }).to_string())
        }
        "remove_task" => {
            if args.get("clear_all").and_then(|v| v.as_bool()) == Some(true) {
                let n = clear_completed(app, true);
                return Ok(json!({ "ok": true, "removed": n }).to_string());
            }
            if args.get("clear_completed").and_then(|v| v.as_bool()) == Some(true) {
                let n = clear_completed(app, false);
                return Ok(json!({ "ok": true, "removed": n }).to_string());
            }
            let id = args.get("id").and_then(|v| v.as_str()).ok_or("Provide id, clear_completed, or clear_all")?;
            let removed = remove_task_by_id(app, id);
            Ok(json!({ "ok": true, "removed": removed }).to_string())
        }
        "list_tasks" => {
            let mut out = json!({ "mcp_tasks": tasks() });
            if args.get("include_agents").and_then(|v| v.as_bool()) == Some(true) {
                out["agents"] = serde_json::to_value(crate::tasks::agents()).unwrap_or(Value::Null);
            }
            if args.get("include_builds").and_then(|v| v.as_bool()) == Some(true) {
                out["builds"] = serde_json::to_value(crate::tasks::builds()).unwrap_or(Value::Null);
            }
            Ok(out.to_string())
        }
        "notify" => {
            let message = args.get("message").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing required field: message")?;
            let title = args.get("title").and_then(|v| v.as_str()).map(str::trim).unwrap_or("");
            let url = args.get("url").and_then(|v| v.as_str()).map(str::trim).unwrap_or("");
            emit_toast(app, if title.is_empty() { "NotchDeck 通知" } else { title }, message, url);
            Ok(json!({ "ok": true }).to_string())
        }
        "get_quota" => {
            let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            let cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
            let cols = crate::usage::fetch_all(&cfg, force);
            Ok(serde_json::to_string(&cols).unwrap_or_else(|_| "[]".into()))
        }
        "update_quota" => {
            let provider = args.get("provider").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing required field: provider")?;
            let plan = args.get("plan").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let arr = args.get("quotas").and_then(|v| v.as_array()).ok_or("Missing required field: quotas")?;
            let mut quotas = Vec::new();
            for item in arr {
                let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("额度").to_string();
                let percent = item.get("percent").and_then(|v| v.as_f64()).map(|p| p.clamp(0.0, 100.0));
                let value = item.get("value").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let reset_at = item.get("reset_at").and_then(|v| v.as_i64());
                let reset_text = item.get("reset_text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                quotas.push(crate::usage::Quota { title, percent, value, reset_at, reset_text });
            }
            crate::usage::set_pushed_quota(provider, plan, quotas);
            let _ = app.emit("usage-changed", ());
            Ok(json!({ "ok": true, "provider": provider }).to_string())
        }
        "install_plugin" => {
            let installed = if let Some(u) = args.get("url").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                crate::plugins::install_from_url(app, u)?
            } else if let Some(m) = args.get("manifest") {
                let files = args
                    .get("files")
                    .and_then(|f| serde_json::from_value::<std::collections::HashMap<String, String>>(f.clone()).ok());
                crate::plugins::install_from_value(app, m.clone(), files)?
            } else {
                return Err("Provide either `manifest` object or `url` string".into());
            };
            Ok(json!({
                "ok": true,
                "plugin": installed
            }).to_string())
        }
        "list_plugins" => {
            let list = crate::plugins::list();
            Ok(serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()))
        }
        "toggle_plugin" => {
            let id = args.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing required field: id")?;
            let enabled = args.get("enabled").and_then(|v| v.as_bool()).ok_or("Missing required field: enabled")?;
            let list = crate::plugins::toggle(app, id, enabled);
            Ok(json!({ "ok": true, "id": id, "enabled": enabled, "total_plugins": list.len() }).to_string())
        }
        "remove_plugin" => {
            let id = args.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing required field: id")?;
            let list = crate::plugins::remove(app, id)?;
            Ok(json!({ "ok": true, "removed": id, "total_plugins": list.len() }).to_string())
        }
        _ => Err(format!("Unknown tool: {name}")),
    }
}
