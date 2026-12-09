//! Shared HTTP agent that honours the user's proxy.
//!
//! Order: the `proxy` setting → HTTPS_PROXY / ALL_PROXY env → system proxy
//! (macOS `scutil --proxy`, Windows Internet Settings). Many services (e.g. the
//! Claude usage API) reject direct connections from some regions, while the user's
//! CLI tools already go through a local proxy.

use serde::Serialize;
use serde_json::Value;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static OVERRIDE: Mutex<String> = Mutex::new(String::new());
static CACHE: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);

/// Called whenever the config changes.
pub fn set_override(proxy: &str) {
    *OVERRIDE.lock().unwrap() = proxy.trim().to_string();
    *CACHE.lock().unwrap() = None;
}

fn env_proxy() -> Option<String> {
    ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy", "HTTP_PROXY", "http_proxy"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
}

#[cfg(target_os = "macos")]
fn system_proxy() -> Option<String> {
    let out = std::process::Command::new("scutil").arg("--proxy").output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let get = |k: &str| s.lines().find_map(|l| l.trim().strip_prefix(&format!("{k} : ")).map(|v| v.trim().to_string()));
    for (en, host, port, scheme) in [("HTTPSEnable", "HTTPSProxy", "HTTPSPort", "http"), ("HTTPEnable", "HTTPProxy", "HTTPPort", "http"), ("SOCKSEnable", "SOCKSProxy", "SOCKSPort", "socks5")] {
        if get(en).as_deref() == Some("1") {
            if let (Some(h), Some(p)) = (get(host), get(port)) {
                return Some(format!("{scheme}://{h}:{p}"));
            }
        }
    }
    None
}

#[cfg(windows)]
fn system_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    let q = |v: &str| {
        std::process::Command::new("reg")
            .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings", "/v", v])
            .creation_flags(0x0800_0000)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
    };
    if !q("ProxyEnable")?.contains("0x1") {
        return None;
    }
    let server = q("ProxyServer")?;
    let val = server.lines().find(|l| l.contains("ProxyServer"))?.split_whitespace().last()?.to_string();
    // "host:port" or "http=host:port;https=host:port"
    let pick = val.split(';').find(|p| p.starts_with("https=")).or_else(|| val.split(';').find(|p| p.starts_with("http="))).unwrap_or(&val);
    let hp = pick.split('=').last()?;
    if hp.contains("://") {
        Some(hp.to_string())
    } else {
        Some(format!("http://{hp}"))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system_proxy() -> Option<String> {
    None
}

pub fn proxy_url() -> Option<String> {
    let o = OVERRIDE.lock().unwrap().clone();
    if o == "direct" {
        return None;
    }
    if !o.is_empty() {
        return Some(o);
    }
    let mut c = CACHE.lock().unwrap();
    if let Some((at, v)) = c.as_ref() {
        if at.elapsed() < Duration::from_secs(60) {
            return v.clone();
        }
    }
    let v = env_proxy().or_else(system_proxy);
    *c = Some((Instant::now(), v.clone()));
    v
}

pub fn agent(timeout: Duration) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new().timeout(timeout);
    if let Some(p) = proxy_url().and_then(|u| ureq::Proxy::new(u).ok()) {
        b = b.proxy(p);
    }
    b.build()
}

pub fn get(url: &str) -> ureq::Request {
    agent(Duration::from_secs(10)).get(url)
}

/* -------------------------- network diagnostics -------------------------- */

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetCheck {
    pub id: String,
    pub name: String,
    pub target: String,
    pub ok: bool,
    /// "ok" | "warn" | "error"
    pub status: String,
    pub latency_ms: Option<u64>,
    pub detail: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetDiagnostics {
    pub ok: bool,
    pub checked_at: i64,
    /// "direct" | "override" | "env" | "system" | "none"
    pub proxy_mode: String,
    pub proxy_url: String,
    pub proxy_ok: Option<bool>,
    pub proxy_error: String,
    pub summary: String,
    pub advice: Vec<String>,
    pub suggested_proxy: Option<String>,
    pub checks: Vec<NetCheck>,
}

/// Detect active proxy mode and URL (freshly, bypassing cache).
pub fn proxy_info() -> (String, Option<String>) {
    let o = OVERRIDE.lock().unwrap().clone();
    if o == "direct" {
        return ("direct".into(), None);
    }
    if !o.is_empty() {
        return ("override".into(), Some(o));
    }
    if let Some(p) = env_proxy() {
        return ("env".into(), Some(p));
    }
    if let Some(p) = system_proxy() {
        return ("system".into(), Some(p));
    }
    ("none".into(), None)
}

fn parse_proxy_host_port(proxy: &str) -> Option<(String, u16)> {
    let stripped = proxy
        .trim()
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(proxy.trim());
    let host_port = stripped.split('/').next().unwrap_or(stripped);
    let host_port = host_port.rsplit('@').next().unwrap_or(host_port);
    let (host, port_s) = host_port.rsplit_once(':')?;
    let port = port_s.parse::<u16>().ok()?;
    let host = host.trim_matches(['[', ']']);
    (!host.is_empty()).then(|| (host.to_string(), port))
}

fn tcp_connect_host_port(host: &str, port: u16, timeout: Duration) -> Result<u64, String> {
    let start = Instant::now();
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS 解析失败：{e}"))?
        .collect();
    if addrs.is_empty() {
        return Err("未解析到 IP 地址".into());
    }
    let mut last_err = String::new();
    for addr in addrs.iter().take(3) {
        match TcpStream::connect_timeout(addr, timeout) {
            Ok(_) => return Ok(start.elapsed().as_millis() as u64),
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(last_err)
}

/// Quick TCP reachability test for the active proxy (returns None if no proxy is active).
pub fn proxy_tcp_reachable(timeout: Duration) -> Option<bool> {
    let url = proxy_url()?;
    let (host, port) = parse_proxy_host_port(&url)?;
    Some(tcp_connect_host_port(&host, port, timeout).is_ok())
}

fn probe_http(id: &str, name: &str, url: &str, use_proxy: bool, timeout: Duration) -> NetCheck {
    let start = Instant::now();
    let ag = if use_proxy {
        agent(timeout)
    } else {
        ureq::AgentBuilder::new().timeout(timeout).build()
    };
    match ag.get(url).set("User-Agent", "NotchDeck-NetCheck/1.0").call() {
        Ok(resp) => {
            let ms = start.elapsed().as_millis() as u64;
            let code = resp.status();
            NetCheck {
                id: id.into(),
                name: name.into(),
                target: url.into(),
                ok: true,
                status: "ok".into(),
                latency_ms: Some(ms),
                detail: format!("HTTP {code} · 连通正常"),
            }
        }
        Err(ureq::Error::Status(code, _)) => {
            // Receiving an HTTP status (e.g. 401/403/404) still proves TCP + TLS + HTTP reached the server.
            let ms = start.elapsed().as_millis() as u64;
            let ok = code < 500;
            NetCheck {
                id: id.into(),
                name: name.into(),
                target: url.into(),
                ok,
                status: if ok { "ok".into() } else { "warn".into() },
                latency_ms: Some(ms),
                detail: if ok {
                    format!("HTTP {code} · 网络已通")
                } else {
                    format!("HTTP {code} · 服务端异常")
                },
            }
        }
        Err(ureq::Error::Transport(t)) => {
            let ms = start.elapsed().as_millis() as u64;
            let kind = t.kind();
            let reason = match kind {
                ureq::ErrorKind::Dns => "DNS 解析失败",
                ureq::ErrorKind::ConnectionFailed => "连接被拒绝或无法建立",
                ureq::ErrorKind::ProxyConnect => "代理连接失败",
                ureq::ErrorKind::ProxyUnauthorized => "代理认证失败",
                ureq::ErrorKind::Io => "连接超时或中断",
                _ => "网络传输错误",
            };
            let msg = t.message().unwrap_or("");
            let detail = if msg.is_empty() {
                reason.to_string()
            } else {
                let short: String = msg.chars().take(60).collect();
                format!("{reason}：{short}")
            };
            NetCheck {
                id: id.into(),
                name: name.into(),
                target: url.into(),
                ok: false,
                status: "error".into(),
                latency_ms: Some(ms),
                detail,
            }
        }
    }
}

/// Run a comprehensive, parallel network diagnostic covering TCP, DNS, proxy, domestic & international HTTPS,
/// GitHub updater, local MCP server, and user-configured endpoints.
pub fn diagnose(cfg: &Value, custom_url: Option<&str>) -> NetDiagnostics {
    // Refresh proxy cache so diagnostics reflect the latest system/env proxy.
    *CACHE.lock().unwrap() = None;
    let (proxy_mode, proxy_opt) = proxy_info();
    let proxy_url_str = proxy_opt.clone().unwrap_or_default();

    let (proxy_ok, proxy_error, proxy_check) = if let Some(ref pu) = proxy_opt {
        let lower = pu.to_lowercase();
        let socks_unsupported = lower.starts_with("socks");
        if socks_unsupported {
            (
                Some(false),
                "当前 HTTP 客户端仅支持 http:// 代理，不支持 socks5 代理".to_string(),
                Some(NetCheck {
                    id: "proxy".into(),
                    name: "代理通道".into(),
                    target: pu.clone(),
                    ok: false,
                    status: "error".into(),
                    latency_ms: None,
                    detail: "不支持 socks5 代理，请改用 HTTP 代理端口（如 http://127.0.0.1:7890）或设为 direct".into(),
                }),
            )
        } else if let Some((host, port)) = parse_proxy_host_port(pu) {
            match tcp_connect_host_port(&host, port, Duration::from_secs(2)) {
                Ok(ms) => (
                    Some(true),
                    String::new(),
                    Some(NetCheck {
                        id: "proxy".into(),
                        name: "代理通道".into(),
                        target: pu.clone(),
                        ok: true,
                        status: "ok".into(),
                        latency_ms: Some(ms),
                        detail: "代理端口可达".into(),
                    }),
                ),
                Err(e) => (
                    Some(false),
                    e.clone(),
                    Some(NetCheck {
                        id: "proxy".into(),
                        name: "代理通道".into(),
                        target: pu.clone(),
                        ok: false,
                        status: "error".into(),
                        latency_ms: None,
                        detail: format!("代理端口无法连接：{e}"),
                    }),
                ),
            }
        } else {
            (
                Some(false),
                "代理地址格式无效".to_string(),
                Some(NetCheck {
                    id: "proxy".into(),
                    name: "代理通道".into(),
                    target: pu.clone(),
                    ok: false,
                    status: "error".into(),
                    latency_ms: None,
                    detail: "代理地址格式无效（示例：http://127.0.0.1:7890）".into(),
                }),
            )
        }
    } else {
        (None, String::new(), None)
    };

    let mcp_enabled = cfg.pointer("/mcp/enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    let mcp_port = cfg.pointer("/mcp/port").and_then(|v| v.as_u64()).unwrap_or(17865);
    let jenkins_url = if cfg.pointer("/jenkins/enabled").and_then(|v| v.as_bool()) == Some(true) {
        cfg.pointer("/jenkins/url").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    } else {
        None
    };
    let custom = custom_url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

    let (tcp_check, dns_check, cn_check, gh_check, ai_check, mcp_check, jenkins_check, custom_check) =
        std::thread::scope(|s| {
            let h_tcp = s.spawn(|| {
                let start = Instant::now();
                let probes = ["223.5.5.5:443", "223.5.5.5:53", "114.114.114.114:53", "1.1.1.1:443"];
                for addr_s in probes {
                    if let Ok(addr) = addr_s.parse::<SocketAddr>() {
                        if TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok() {
                            return NetCheck {
                                id: "tcp".into(),
                                name: "基础网络 (TCP)".into(),
                                target: addr_s.into(),
                                ok: true,
                                status: "ok".into(),
                                latency_ms: Some(start.elapsed().as_millis() as u64),
                                detail: "公网 TCP 连通正常".into(),
                            };
                        }
                    }
                }
                NetCheck {
                    id: "tcp".into(),
                    name: "基础网络 (TCP)".into(),
                    target: "223.5.5.5 / 1.1.1.1".into(),
                    ok: false,
                    status: "error".into(),
                    latency_ms: Some(start.elapsed().as_millis() as u64),
                    detail: "直连公网探针全部超时或被防火墙拦截".into(),
                }
            });

            let h_dns = s.spawn(|| {
                let start = Instant::now();
                let ok_cn = ("www.baidu.com", 443).to_socket_addrs().is_ok_and(|mut it| it.next().is_some());
                let ok_gh = ("github.com", 443).to_socket_addrs().is_ok_and(|mut it| it.next().is_some());
                let ms = start.elapsed().as_millis() as u64;
                if ok_cn && ok_gh {
                    NetCheck {
                        id: "dns".into(),
                        name: "DNS 域名解析".into(),
                        target: "baidu.com / github.com".into(),
                        ok: true,
                        status: "ok".into(),
                        latency_ms: Some(ms),
                        detail: "域名解析正常".into(),
                    }
                } else if ok_cn || ok_gh {
                    NetCheck {
                        id: "dns".into(),
                        name: "DNS 域名解析".into(),
                        target: "baidu.com / github.com".into(),
                        ok: true,
                        status: "warn".into(),
                        latency_ms: Some(ms),
                        detail: if !ok_gh { "国内域名正常，github.com 解析失败".into() } else { "github.com 正常，国内域名解析失败".into() },
                    }
                } else {
                    NetCheck {
                        id: "dns".into(),
                        name: "DNS 域名解析".into(),
                        target: "baidu.com / github.com".into(),
                        ok: false,
                        status: "error".into(),
                        latency_ms: Some(ms),
                        detail: "DNS 解析失败，请检查本机 DNS 设置".into(),
                    }
                }
            });

            let h_cn = s.spawn(|| {
                let c = probe_http("domestic", "常规公网 (HTTPS)", "https://connectivitycheck.platform.hicloud.com/generate_204", true, Duration::from_secs(5));
                if c.ok {
                    c
                } else {
                    probe_http("domestic", "常规公网 (HTTPS)", "https://www.baidu.com", true, Duration::from_secs(5))
                }
            });

            let h_gh = s.spawn(|| {
                probe_http("github", "GitHub / 自动更新", "https://api.github.com/zen", true, Duration::from_secs(6))
            });

            let h_ai = s.spawn(|| {
                probe_http("ai", "AI 国际接口", "https://api.anthropic.com", true, Duration::from_secs(6))
            });

            let h_mcp = s.spawn(move || {
                if !mcp_enabled {
                    return None;
                }
                Some(probe_http("mcp", "本地 MCP 服务", &format!("http://127.0.0.1:{mcp_port}/health"), false, Duration::from_secs(2)))
            });

            let h_jenkins = s.spawn(|| {
                jenkins_url.as_deref().map(|u| probe_http("jenkins", "Jenkins 服务", u, true, Duration::from_secs(6)))
            });

            let h_custom = s.spawn(|| {
                custom.as_deref().map(|u| {
                    let target = if u.starts_with("http://") || u.starts_with("https://") {
                        u.to_string()
                    } else {
                        format!("https://{u}")
                    };
                    probe_http("custom", "自定义地址", &target, true, Duration::from_secs(6))
                })
            });

            (
                h_tcp.join().unwrap(),
                h_dns.join().unwrap(),
                h_cn.join().unwrap(),
                h_gh.join().unwrap(),
                h_ai.join().unwrap(),
                h_mcp.join().unwrap(),
                h_jenkins.join().unwrap(),
                h_custom.join().unwrap(),
            )
        });

    let mut checks = Vec::new();
    checks.push(tcp_check.clone());
    checks.push(dns_check.clone());
    if let Some(pc) = proxy_check {
        checks.push(pc);
    }
    checks.push(cn_check.clone());
    checks.push(gh_check.clone());
    checks.push(ai_check.clone());
    if let Some(mc) = mcp_check {
        checks.push(mc);
    }
    if let Some(jc) = jenkins_check {
        checks.push(jc);
    }
    if let Some(cc) = custom_check {
        checks.push(cc);
    }

    let mut advice = Vec::new();
    let mut suggested_proxy: Option<String> = None;

    let summary = if proxy_ok == Some(false) {
        advice.push(format!("当前生效的代理（{proxy_url_str}）无法连接，会导致天气、更新、AI 额度等全部网络请求失败。"));
        advice.push("如果代理软件已关闭或端口已更改，请点击下方「切换为直连」或重新填写正确的 HTTP 代理地址。".into());
        suggested_proxy = Some("direct".into());
        "代理不可达，导致应用网络不通".into()
    } else if !tcp_check.ok && !dns_check.ok && !cn_check.ok {
        advice.push("基础 TCP、DNS 与 HTTPS 均无法连通，请检查本机 Wi-Fi / 网线、VPN 或企业防火墙设置。".into());
        "本机无法访问公网".into()
    } else if cn_check.ok && (!gh_check.ok || !ai_check.ok) {
        if proxy_opt.is_none() {
            advice.push("国内网络正常，但 GitHub / 国际 AI 接口无法直连（常见于未开启代理）。".into());
            advice.push("如需使用自动更新或海外 AI 接口，请在上方「网络代理」中填写本地代理（如 http://127.0.0.1:7890）。".into());
        } else {
            advice.push("当前代理可连通本地端口，但访问 GitHub / 国际接口失败，请检查代理节点是否可用。".into());
        }
        "基础网络正常，国际服务 / 更新通道受限".into()
    } else if !cn_check.ok && tcp_check.ok {
        advice.push("底层 TCP 通畅但 HTTPS 请求失败，可能是系统代理异常、TLS 证书拦截或防火墙限制。".into());
        if proxy_opt.is_some() {
            suggested_proxy = Some("direct".into());
        }
        "HTTPS 请求受阻".into()
    } else {
        "网络连接正常".into()
    };

    let all_core_ok = proxy_ok != Some(false) && cn_check.ok && gh_check.ok && ai_check.ok;
    let checked_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    NetDiagnostics {
        ok: all_core_ok,
        checked_at,
        proxy_mode,
        proxy_url: proxy_url_str,
        proxy_ok,
        proxy_error,
        summary,
        advice,
        suggested_proxy,
        checks,
    }
}
