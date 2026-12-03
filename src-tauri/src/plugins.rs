//! Declarative local plugin engine for NotchDeck.
//!
//! Plugins live in `<data_dir>/plugins/<plugin-id>/plugin.json`.
//! Each plugin can declare:
//! - `tabs`: custom categories in the MCP Tasks overview
//! - `pollers`: periodic background sync scripts
//! - `refreshRules`: per-task refresh commands matched by URL/source
//! - `headerActions`: global buttons in the MCP Tasks header (e.g. Weekly Report)
//! - `taskActions`: row/detail buttons matched by task source/id/state/url/detail

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSubTab {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub title_contains: String,
    #[serde(default)]
    pub detail_contains: String,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub id_prefixes: Vec<String>,
    #[serde(default)]
    pub fallback: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginBatchAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub confirm_label: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub confirm: bool,
    pub command: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginTab {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub id_prefixes: Vec<String>,
    #[serde(default)]
    pub exclude_from_all_badge: bool,
    #[serde(default)]
    pub sub_tabs: Vec<PluginSubTab>,
    #[serde(default)]
    pub batch_copy_header: String,
    #[serde(default)]
    pub batch_copy_line_template: String,
    #[serde(default)]
    pub batch_actions: Vec<PluginBatchAction>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPoller {
    pub id: String,
    #[serde(default = "default_interval")]
    pub interval_sec: u64,
    pub command: String,
}

fn default_interval() -> u64 {
    60
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRefreshRule {
    #[serde(default)]
    pub url_contains: String,
    #[serde(default)]
    pub source: String,
    pub command: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginHeaderAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub title: String,
    pub command: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub copy_output: bool,
    #[serde(default)]
    pub preview_output: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionMatch {
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub id_prefixes: Vec<String>,
    #[serde(default)]
    pub states: Vec<String>,
    #[serde(default)]
    pub exclude_states: Vec<String>,
    #[serde(default)]
    pub url_contains: String,
    #[serde(default)]
    pub detail_contains: String,
    #[serde(default)]
    pub exclude_detail_contains: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginTaskAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub detail_label: String,
    #[serde(default)]
    pub confirm_label: String,
    #[serde(default)]
    pub title: String,
    /// "row" | "detail" | "both"
    #[serde(default = "default_placement")]
    pub placement: String,
    /// "default" | "blue" | "green" | "purple" | "primary"
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub confirm: bool,
    /// If true, mark the task done silently before executing the command (prevents poller notification race).
    #[serde(default)]
    pub pre_mark_done: bool,
    /// Optional: if any task step label contains this text and is `done`, render checked label/style.
    #[serde(default)]
    pub checked_step_contains: String,
    #[serde(default)]
    pub checked_label: String,
    #[serde(default)]
    pub checked_detail_label: String,
    #[serde(default)]
    pub r#match: ActionMatch,
    /// If set, copies this template directly on the frontend without invoking a shell command.
    #[serde(default)]
    pub copy_template: String,
    /// If true, copy command stdout directly to the clipboard on the frontend.
    #[serde(default)]
    pub copy_output: bool,
    /// Shell command to execute when clicked (supports {{id}}, {{numericId}}, {{title}}, {{url}}, {{targetBranch}}, {{pluginDir}}).
    #[serde(default)]
    pub command: String,
}

fn default_placement() -> String {
    "detail".into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tabs: Vec<PluginTab>,
    #[serde(default)]
    pub pollers: Vec<PluginPoller>,
    #[serde(default)]
    pub refresh_rules: Vec<PluginRefreshRule>,
    #[serde(default)]
    pub header_actions: Vec<PluginHeaderAction>,
    #[serde(default)]
    pub task_actions: Vec<PluginTaskAction>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PollerStatus {
    pub id: String,
    pub last_run_at: i64,
    pub last_ok: bool,
    pub last_error: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadedPlugin {
    #[serde(flatten)]
    pub manifest: PluginManifest,
    pub enabled: bool,
    pub dir: String,
    #[serde(default)]
    pub poller_statuses: Vec<PollerStatus>,
}

static PLUGINS: Mutex<Vec<LoadedPlugin>> = Mutex::new(Vec::new());
static POLLER_STATUS: Mutex<Option<HashMap<String, PollerStatus>>> = Mutex::new(None);

fn attach_poller_statuses(list: &mut [LoadedPlugin]) {
    let guard = POLLER_STATUS.lock().unwrap();
    let Some(map) = guard.as_ref() else { return };
    for p in list.iter_mut() {
        p.poller_statuses = p
            .manifest
            .pollers
            .iter()
            .filter_map(|pl| map.get(&format!("{}::{}", p.manifest.id, pl.id)).cloned())
            .collect();
    }
}

pub fn plugins_dir() -> PathBuf {
    let d = crate::extras::data_dir().join("plugins");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn disabled_set(cfg: &Value) -> HashSet<String> {
    cfg.get("disabledPlugins")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Scan `<data_dir>/plugins/*/plugin.json` and update the in-memory registry.
pub fn reload() -> Vec<LoadedPlugin> {
    let cfg = crate::config::load();
    reload_with_cfg(&cfg)
}

fn reload_with_cfg(cfg: &Value) -> Vec<LoadedPlugin> {
    let dir = plugins_dir();
    let disabled = disabled_set(cfg);
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        paths.sort();
        for p in paths {
            let mf = p.join("plugin.json");
            let Ok(raw) = std::fs::read_to_string(&mf) else { continue };
            let Ok(mut manifest) = serde_json::from_str::<PluginManifest>(&raw) else {
                eprintln!("[notchdeck] invalid plugin.json in {}", p.display());
                continue;
            };
            if manifest.id.trim().is_empty() {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    manifest.id = name.to_string();
                }
            }
            let enabled = !disabled.contains(&manifest.id);
            out.push(LoadedPlugin {
                manifest,
                enabled,
                dir: p.to_string_lossy().to_string(),
                poller_statuses: Vec::new(),
            });
        }
    }
    attach_poller_statuses(&mut out);
    *PLUGINS.lock().unwrap() = out.clone();
    out
}

pub fn list() -> Vec<LoadedPlugin> {
    let mut out = PLUGINS.lock().unwrap().clone();
    attach_poller_statuses(&mut out);
    out
}

pub fn toggle(app: &AppHandle, id: &str, enabled: bool) -> Vec<LoadedPlugin> {
    let mut cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
    let mut dis = disabled_set(&cfg);
    if enabled {
        dis.remove(id);
    } else {
        dis.insert(id.to_string());
    }
    let mut vec: Vec<String> = dis.into_iter().collect();
    vec.sort();
    cfg["disabledPlugins"] = json!(vec);
    let _ = crate::config::save(&cfg);
    *app.state::<crate::AppState>().config.lock().unwrap() = cfg.clone();
    let _ = app.emit("config-changed", cfg.clone());
    let loaded = reload_with_cfg(&cfg);
    let _ = app.emit("plugins-changed", &loaded);
    loaded
}

pub fn open_dir() -> Result<(), String> {
    let dir = plugins_dir();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&dir).spawn();
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(&dir).spawn();
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    let r = std::process::Command::new("xdg-open").arg(&dir).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

fn sanitize_plugin_id(id: &str) -> Result<String, String> {
    let clean = id.trim();
    if clean.is_empty() || clean.len() > 64 {
        return Err("插件 id 不能为空且长度不能超过 64".into());
    }
    if !clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("插件 id 只能包含字母、数字、- 和 _".into());
    }
    Ok(clean.to_string())
}

fn safe_rel_path(rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if p.is_absolute() || rel.trim().is_empty() {
        return Err(format!("非法文件路径：{rel}"));
    }
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            _ => return Err(format!("非法文件路径：{rel}")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("非法文件路径：{rel}"));
    }
    Ok(out)
}

/// Install or update a local plugin from a JSON manifest (or `{ manifest, files }` bundle),
/// enable it immediately, and emit `plugins-changed` so the UI updates live.
pub fn install_from_value(
    app: &AppHandle,
    raw: Value,
    extra_files: Option<HashMap<String, String>>,
) -> Result<LoadedPlugin, String> {
    let (manifest_val, bundle_files): (Value, HashMap<String, String>) = if let Some(m) = raw.get("manifest") {
        let bf: HashMap<String, String> = raw
            .get("files")
            .and_then(|f| serde_json::from_value(f.clone()).ok())
            .unwrap_or_default();
        (m.clone(), bf)
    } else {
        (raw, HashMap::new())
    };

    let mut manifest: PluginManifest = serde_json::from_value(manifest_val)
        .map_err(|e| format!("插件配置 plugin.json 格式错误：{e}"))?;
    manifest.id = sanitize_plugin_id(&manifest.id)?;
    if manifest.name.trim().is_empty() {
        manifest.name = manifest.id.clone();
    }

    let target_dir = plugins_dir().join(&manifest.id);
    std::fs::create_dir_all(&target_dir).map_err(|e| format!("创建插件目录失败：{e}"))?;

    let pretty = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(target_dir.join("plugin.json"), pretty).map_err(|e| format!("写入 plugin.json 失败：{e}"))?;

    let mut all_files = bundle_files;
    if let Some(ef) = extra_files {
        for (k, v) in ef {
            all_files.insert(k, v);
        }
    }
    for (rel, content) in all_files {
        let rel_path = safe_rel_path(&rel)?;
        let full = target_dir.join(&rel_path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建子目录失败：{e}"))?;
        }
        std::fs::write(&full, content).map_err(|e| format!("写入文件 {rel} 失败：{e}"))?;
        #[cfg(unix)]
        if rel.ends_with(".sh") || rel.ends_with(".py") {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&full, std::fs::Permissions::from_mode(0o755));
        }
    }

    let mut cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
    let mut dis = disabled_set(&cfg);
    if dis.remove(&manifest.id) {
        let mut vec: Vec<String> = dis.into_iter().collect();
        vec.sort();
        cfg["disabledPlugins"] = json!(vec);
        let _ = crate::config::save(&cfg);
        *app.state::<crate::AppState>().config.lock().unwrap() = cfg.clone();
        let _ = app.emit("config-changed", cfg.clone());
    }

    let loaded = reload_with_cfg(&cfg);
    let _ = app.emit("plugins-changed", &loaded);
    loaded
        .into_iter()
        .find(|p| p.manifest.id == manifest.id)
        .ok_or_else(|| "插件写入成功但重新加载失败".into())
}

/// Fetch a `plugin.json` (or `{ manifest, files }` bundle) over HTTP(S) and install it.
pub fn install_from_url(app: &AppHandle, url: &str) -> Result<LoadedPlugin, String> {
    let u = url.trim();
    if !(u.starts_with("https://") || u.starts_with("http://")) {
        return Err("插件地址必须以 http:// 或 https:// 开头".into());
    }
    let resp = crate::net::get(u)
        .call()
        .map_err(|e| format!("拉取插件失败：{e}"))?;
    let body = resp.into_string().map_err(|e| format!("读取插件内容失败：{e}"))?;
    let val: Value = serde_json::from_str(&body).map_err(|e| format!("解析插件 JSON 失败：{e}"))?;
    install_from_value(app, val, None)
}

/// Uninstall a local plugin by id and emit `plugins-changed`.
pub fn remove(app: &AppHandle, id: &str) -> Result<Vec<LoadedPlugin>, String> {
    let clean = sanitize_plugin_id(id)?;
    let target_dir = plugins_dir().join(&clean);
    if target_dir.exists() {
        std::fs::remove_dir_all(&target_dir).map_err(|e| format!("删除插件目录失败：{e}"))?;
    }
    let mut cfg = app.state::<crate::AppState>().config.lock().unwrap().clone();
    let mut dis = disabled_set(&cfg);
    if dis.remove(&clean) {
        let mut vec: Vec<String> = dis.into_iter().collect();
        vec.sort();
        cfg["disabledPlugins"] = json!(vec);
        let _ = crate::config::save(&cfg);
        *app.state::<crate::AppState>().config.lock().unwrap() = cfg.clone();
        let _ = app.emit("config-changed", cfg.clone());
    }
    let loaded = reload_with_cfg(&cfg);
    let _ = app.emit("plugins-changed", &loaded);
    Ok(loaded)
}

/// If any enabled plugin defines a matching `refreshRule`, execute it and return `Some(Result)`.
pub fn try_refresh_task(task: &crate::mcp::McpTask, silent: bool) -> Option<Result<(), String>> {
    let active = list();
    for p in active {
        if !p.enabled {
            continue;
        }
        for rule in &p.manifest.refresh_rules {
            if rule.command.trim().is_empty() {
                continue;
            }
            let url_ok = rule.url_contains.is_empty() || task.url.contains(&rule.url_contains);
            let src_ok = rule.source.is_empty() || task.source.eq_ignore_ascii_case(&rule.source);
            if url_ok && src_ok {
                let silent_flag = if silent { "--silent" } else { "" };
                let cmd = expand_template(&rule.command, &p.dir, Some(task))
                    .replace("{{silentFlag}}", silent_flag);
                return Some(run_shell(&cmd).map(|_| ()));
            }
        }
    }
    None
}

fn sh_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn extract_numeric_id(id: &str, url: &str) -> String {
    for src in [id, url] {
        let digits: String = src
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            return digits;
        }
    }
    String::new()
}

fn extract_target_branch(detail: &str) -> String {
    for line in detail.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("分支：").or_else(|| l.strip_prefix("分支:")) {
            if let Some((_, dst)) = rest.split_once('→').or_else(|| rest.split_once("->")) {
                return dst.trim().to_string();
            }
        }
    }
    String::new()
}

fn expand_template(cmd: &str, plugin_dir: &str, task: Option<&crate::mcp::McpTask>) -> String {
    let mut s = cmd.replace("{{pluginDir}}", &sh_escape(plugin_dir));
    if let Some(t) = task {
        let num = extract_numeric_id(&t.id, &t.url);
        let branch = extract_target_branch(&t.detail);
        s = s
            .replace("{{id}}", &sh_escape(&t.id))
            .replace("{{numericId}}", &sh_escape(&num))
            .replace("{{title}}", &sh_escape(&t.title))
            .replace("{{url}}", &sh_escape(&t.url))
            .replace("{{source}}", &sh_escape(&t.source))
            .replace("{{state}}", &sh_escape(&t.state))
            .replace("{{targetBranch}}", &sh_escape(&branch));
    }
    s
}

fn run_shell(cmd: &str) -> Result<String, String> {
    #[cfg(not(windows))]
    let out = {
        // GUI apps on macOS don't load ~/.zshrc in `-lc`; source it quietly if present so exported tokens/PATH are available.
        let wrapped = format!("[ -f \"$HOME/.zshrc\" ] && source \"$HOME/.zshrc\" >/dev/null 2>&1 || true; {cmd}");
        std::process::Command::new("/bin/zsh")
            .args(["-lc", &wrapped])
            .output()
            .map_err(|e| format!("执行插件命令失败：{e}"))?
    };
    #[cfg(windows)]
    let out = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .args(["/C", cmd])
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| format!("执行插件命令失败：{e}"))?
    };
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(msg.chars().take(200).collect());
    }
    Ok(stdout)
}

/// Execute a plugin's headerAction or taskAction and return its output/message.
pub fn run_action(app: &AppHandle, plugin_id: &str, action_id: &str, task_id: Option<&str>) -> Result<String, String> {
    let plugin = PLUGINS
        .lock()
        .unwrap()
        .iter()
        .find(|p| p.manifest.id == plugin_id && p.enabled)
        .cloned()
        .ok_or_else(|| format!("插件未启用或不存在：{plugin_id}"))?;

    let (cmd_tpl, is_header, pre_mark_done) = if task_id.is_none() {
        let act = plugin
            .manifest
            .header_actions
            .iter()
            .find(|a| a.id == action_id)
            .ok_or_else(|| format!("未找到插件顶部操作：{action_id}"))?;
        (act.command.clone(), true, false)
    } else {
        let act = plugin
            .manifest
            .task_actions
            .iter()
            .find(|a| a.id == action_id)
            .ok_or_else(|| format!("未找到插件任务操作：{action_id}"))?;
        (act.command.clone(), false, act.pre_mark_done)
    };

    if cmd_tpl.trim().is_empty() {
        return Err("该插件操作未配置 command".into());
    }

    let task = match task_id {
        Some(tid) => Some(
            crate::mcp::tasks()
                .into_iter()
                .find(|t| t.id == tid)
                .ok_or_else(|| format!("未找到任务：{tid}"))?,
        ),
        None => None,
    };

    if pre_mark_done {
        if let Some(tid) = task_id {
            crate::mcp::mark_task_done_silently(app, tid);
        }
    }

    let cmd = expand_template(&cmd_tpl, &plugin.dir, task.as_ref());
    let stdout = run_shell(&cmd)?;

    let list = crate::mcp::tasks();
    let _ = app.emit("mcp-tasks-changed", &list);

    if !is_header {
        if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
            if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
                return Ok(m.to_string());
            }
        }
    }
    Ok(if stdout.is_empty() { "操作已完成".into() } else { stdout })
}

/// Execute a tab-level batch action on multiple selected task IDs.
pub fn run_batch_action(
    app: &AppHandle,
    plugin_id: &str,
    tab_id: &str,
    action_id: &str,
    task_ids: &[String],
) -> Result<String, String> {
    if task_ids.is_empty() {
        return Err("请先勾选至少一条任务".into());
    }
    let plugin = PLUGINS
        .lock()
        .unwrap()
        .iter()
        .find(|p| p.manifest.id == plugin_id && p.enabled)
        .cloned()
        .ok_or_else(|| format!("插件未启用或不存在：{plugin_id}"))?;
    let tab = plugin
        .manifest
        .tabs
        .iter()
        .find(|t| t.id == tab_id)
        .ok_or_else(|| format!("未找到插件标签页：{tab_id}"))?;
    let act = tab
        .batch_actions
        .iter()
        .find(|a| a.id == action_id)
        .ok_or_else(|| format!("未找到批量操作：{action_id}"))?;
    if act.command.trim().is_empty() {
        return Err("该批量操作未配置 command".into());
    }

    let all_tasks = crate::mcp::tasks();
    let mut escaped_ids: Vec<String> = Vec::new();
    let mut escaped_num_ids: Vec<String> = Vec::new();
    for tid in task_ids {
        escaped_ids.push(sh_escape(tid));
        let url = all_tasks
            .iter()
            .find(|t| t.id == *tid)
            .map(|t| t.url.as_str())
            .unwrap_or("");
        let nid = extract_numeric_id(tid, url);
        if !nid.is_empty() {
            escaped_num_ids.push(sh_escape(&nid));
        }
    }

    let cmd = act
        .command
        .replace("{{pluginDir}}", &sh_escape(&plugin.dir))
        .replace("{{ids}}", &escaped_ids.join(" "))
        .replace("{{numericIds}}", &escaped_num_ids.join(" "));

    let stdout = run_shell(&cmd)?;
    let list = crate::mcp::tasks();
    let _ = app.emit("mcp-tasks-changed", &list);
    if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
        if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
            return Ok(m.to_string());
        }
    }
    Ok(if stdout.is_empty() { "批量操作已完成".into() } else { stdout })
}

/// Background scheduler that runs every enabled plugin's `pollers` at their configured intervals.
pub fn spawn_pollers() {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(4));
        let mut last_run: std::collections::HashMap<String, Instant> = std::collections::HashMap::new();
        loop {
            let active = list();
            let now = Instant::now();
            for p in active {
                if !p.enabled {
                    continue;
                }
                for poller in &p.manifest.pollers {
                    if poller.command.trim().is_empty() {
                        continue;
                    }
                    let key = format!("{}::{}", p.manifest.id, poller.id);
                    let interval = Duration::from_secs(poller.interval_sec.max(15));
                    let due = last_run
                        .get(&key)
                        .map(|t| now.duration_since(*t) >= interval)
                        .unwrap_or(true);
                    if due {
                        last_run.insert(key.clone(), now);
                        let cmd = expand_template(&poller.command, &p.dir, None);
                        let res = run_shell(&cmd);
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let st = match res {
                            Ok(_) => PollerStatus {
                                id: poller.id.clone(),
                                last_run_at: ts,
                                last_ok: true,
                                last_error: String::new(),
                            },
                            Err(e) => PollerStatus {
                                id: poller.id.clone(),
                                last_run_at: ts,
                                last_ok: false,
                                last_error: e,
                            },
                        };
                        let mut guard = POLLER_STATUS.lock().unwrap();
                        guard.get_or_insert_with(HashMap::new).insert(key, st);
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}
