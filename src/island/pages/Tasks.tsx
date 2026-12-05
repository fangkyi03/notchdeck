import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { api } from "../../lib/api";
import { Icon } from "../../lib/icons";
import type { ActionMatch, AgentTask, Build, JobParam, McpTask, PluginHeaderAction, PluginSubTab, PluginTab, PluginTaskAction } from "../../lib/types";
import { useData } from "../data";

const base = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? p;

/** "45 秒" / "12 分钟" / "2 小时 5 分" / "7 天" */
export function dur(s: number): string {
  s = Math.max(0, Math.round(s));
  if (s < 60) return `${s} 秒`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} 分钟`;
  const h = Math.floor(m / 60);
  if (h >= 24) return `${Math.floor(h / 24)} 天`;
  return `${h} 小时 ${m % 60} 分`;
}
function ago(t: number, now: number): string {
  const s = now - t;
  if (s < 60) return "刚刚";
  if (s < 3600) return `${Math.floor(s / 60)} 分钟前`;
  if (s < 86400) return `${Math.floor(s / 3600)} 小时前`;
  return `${Math.floor(s / 86400)} 天前`;
}

const STATE_TEXT: Record<AgentTask["state"], string> = { running: "运行中", done: "已完成", idle: "已停止" };
const MCP_STATE_TEXT: Record<McpTask["state"], string> = { running: "运行中", done: "已完成", failed: "失败", pending: "等待中", warning: "警告" };
const BUILD_COLOR: Record<Build["state"], string> = { building: "var(--accent)", success: "#30d158", failure: "#ff453a", unstable: "#ff9f0a", aborted: "#8e8e93", notbuilt: "#8e8e93", error: "#ff453a" };
const BUILD_TEXT: Record<Build["state"], string> = { building: "构建中", success: "成功", failure: "失败", unstable: "不稳定", aborted: "已中止", notbuilt: "未构建", error: "出错" };

function mcpPct(t: McpTask): number | null {
  if (t.progress != null) return Math.max(0, Math.min(100, t.progress));
  if (t.steps.length > 0) {
    const done = t.steps.filter((s) => s.status === "done" || s.status === "skipped").length;
    return Math.round((done / t.steps.length) * 100);
  }
  return null;
}

function mcpBadge(source: string, id = ""): { letter: string; cls: string; icon?: string } {
  const s = source.toLowerCase();
  const lid = id.toLowerCase();
  if (s.includes("gitlab") || s.includes("github") || s === "git" || s === "mr" || s === "pr") return { letter: "G", cls: "gitlab", icon: "gitPr" };
  if (s.includes("jenkins") || s.includes("ci") || s === "build") return { letter: "J", cls: "jenkins" };
  if (s.includes("story") || s.includes("req") || s.includes("epic")) return { letter: "需", cls: "story" };
  if (s.includes("bug") || s.includes("defect")) return { letter: "B", cls: "bug" };
  if (s.includes("issue") || s.includes("jira") || s.includes("linear") || s.includes("tracker") || lid.includes("-task-")) return { letter: "任", cls: "tracker" };
  if (s.includes("proto") || s.includes("axure") || s.includes("doc")) return { letter: "P", cls: "proto" };
  if (s.includes("deploy") || s.includes("ship")) return { letter: "D", cls: "deploy" };
  return { letter: (source.trim()[0] || "M").toUpperCase(), cls: "mcp" };
}

type GitMrMeta = {
  hasReviewer: boolean;
  approved: boolean;
  reviewerLabel: string;
  reviewerTitle: string;
  mergeState: "merged" | "closed" | "conflict" | "open";
  mergeLabel: string;
  mergeTitle: string;
  targetBranch: string;
};

function extractStoryId(t: McpTask): number {
  const hay = `${t.title} ${t.detail} ${t.id}`;
  const m =
    hay.match(/#(\d{4,6})\b/) ||
    hay.match(/personal\/(\d{4,6})\b/) ||
    hay.match(/[:：]\s*(\d{4,6})\b/) ||
    hay.match(/story-(\d{4,6})\b/i);
  return m ? Number(m[1]) : 0;
}

function isOverdueGitMr(t: McpTask, nowSec: number): boolean {
  const git = parseGitMrMeta(t);
  if (!git) return false;
  if (git.mergeState !== "open" && git.mergeState !== "conflict") return false;
  return t.state === "warning" || (t.started > 0 && nowSec - t.started >= 300);
}

function parseGitMrMeta(t: McpTask): GitMrMeta | null {
  const s = (t.source || "").toLowerCase();
  if (!(s.includes("gitlab") || s.includes("github") || s === "git" || s === "mr" || s === "pr")) return null;
  const detail = t.detail || "";
  const revMatch = detail.match(/(?:审核人|审批人|Reviewer)[：:]\s*([^\n]+)/i);
  const revStep = t.steps.find((st) => /审核|审批|reviewer/i.test(st.label));
  const rawRev = (revMatch?.[1] || revStep?.detail || "").trim();
  const approved = /已批|已审批|approved/i.test(rawRev) || t.steps.some((st) => /审批通过/.test(st.label) && st.status === "done");
  const approvedNamesMatch = rawRev.match(/已批(?:准)?[：:]\s*([^）)]+)/);
  const cleanNames = rawRev.replace(/[（(][^）)]*[）)]/g, "").trim();
  const baseValid = Boolean(cleanNames) && !/^(未指定|无|暂无|none)/i.test(cleanNames);
  const namesSource = baseValid ? cleanNames : (approvedNamesMatch?.[1] || "").trim();
  const hasReviewer = baseValid || approved || Boolean(namesSource);
  const names = namesSource ? namesSource.split(/[、,，\s]+/).filter(Boolean) : [];
  const reviewerLabel = !hasReviewer
    ? "无审核人"
    : names.length > 1
      ? `${names[0]} +${names.length - 1}`
      : names[0] || (approved ? "已审批" : "已指派");

  const isMerged = t.state === "done" || /状态[：:]\s*merged/i.test(detail) || /已合并/.test(detail);
  const isClosed = !isMerged && (t.state === "failed" || /状态[：:]\s*closed/i.test(detail) || /已关闭/.test(detail));
  const hasConflict = !isMerged && !isClosed && (/冲突|conflict/i.test(detail) || t.steps.some((st) => /冲突|conflict/i.test(st.detail)));
  const mergeState: GitMrMeta["mergeState"] = isMerged ? "merged" : isClosed ? "closed" : hasConflict ? "conflict" : "open";
  const mergeLabel = isMerged ? "已合并" : isClosed ? "已关闭" : hasConflict ? "有冲突" : "待合并";
  const branchMatch = detail.match(/分支[：:]\s*([^\n]+)/);
  const targetBranch = branchMatch?.[1]?.split(/→|->/).pop()?.trim() || "";
  return {
    hasReviewer,
    approved,
    reviewerLabel,
    reviewerTitle: hasReviewer ? `审核人：${rawRev}` : "暂未指定审核人",
    mergeState,
    mergeLabel,
    mergeTitle: branchMatch ? `${mergeLabel}（${branchMatch[1]}）` : mergeLabel,
    targetBranch,
  };
}

function matchPipeExpr(haystack: string, expr: string): boolean {
  const parts = expr.split("|").map((s) => s.trim()).filter(Boolean);
  if (!parts.length) return true;
  return parts.some((p) => haystack.includes(p));
}

function matchesAction(t: McpTask, m: ActionMatch): boolean {
  const src = (t.source || "").toLowerCase();
  const hasSrc = m.sources.length > 0;
  const hasPref = m.idPrefixes.length > 0;
  if (hasSrc || hasPref) {
    const srcOk = hasSrc && m.sources.some((s) => s.toLowerCase() === src);
    const prefOk = hasPref && m.idPrefixes.some((p) => (t.id || "").startsWith(p));
    if (hasSrc && hasPref ? !(srcOk || prefOk) : hasSrc ? !srcOk : !prefOk) return false;
  }
  if (m.states.length > 0 && !m.states.includes(t.state)) return false;
  if (m.excludeStates.length > 0 && m.excludeStates.includes(t.state)) return false;
  if (m.urlContains && !matchPipeExpr(t.url || "", m.urlContains)) return false;
  if (m.detailContains && !matchPipeExpr(t.detail || "", m.detailContains)) return false;
  if (m.excludeDetailContains && matchPipeExpr(t.detail || "", m.excludeDetailContains)) return false;
  return true;
}

function expandCopyTemplate(tpl: string, t: McpTask): string {
  const numericId = (t.id.match(/(\d+)/) || t.title.match(/#?(\d{4,6})/) || t.url.match(/(\d+)/))?.[1] || "";
  const cleanTitle = t.title
    .replace(/^【[^】]*】\s*/, "")
    .replace(numericId ? new RegExp(`^#?${numericId}\\s*`) : /^$/, "")
    .trim();
  const firstDetailLine = (t.detail || "").split("\n")[0]?.trim() || "";
  return tpl
    .replaceAll("{{id}}", t.id)
    .replaceAll("{{numericId}}", numericId)
    .replaceAll("{{title}}", t.title)
    .replaceAll("{{cleanTitle}}", cleanTitle)
    .replaceAll("{{url}}", t.url || "")
    .replaceAll("{{firstDetailLine}}", firstDetailLine)
    .trim();
}

function styleBtnClass(style: string, isConfirm: boolean, isCopied: boolean, isChecked: boolean): string {
  const baseCls =
    style === "blue" ? "mcp-deploy-btn"
      : style === "green" ? "mcp-finish-btn"
      : style === "purple" ? "mcp-verify-btn"
      : style === "check" ? "mcp-check-btn"
      : style === "primary" ? "primary"
      : "mcp-copy-btn";
  return [
    "pill-btn",
    baseCls,
    isConfirm ? "confirm" : "",
    isCopied ? "ok" : "",
    isChecked ? "checked" : "",
  ].filter(Boolean).join(" ");
}

type BoundTaskAction = { pluginId: string; action: PluginTaskAction };
type BoundHeaderAction = { pluginId: string; action: PluginHeaderAction };

function McpTaskRow({
  t,
  now,
  open,
  isRead,
  linkedMrOverdue,
  selectMode,
  selected,
  onToggleSelect,
  onOpen,
  onMarkRead,
  taskActions,
}: {
  t: McpTask;
  now: number;
  open: boolean;
  isRead: boolean;
  linkedMrOverdue?: boolean;
  selectMode: boolean;
  selected: boolean;
  onToggleSelect: () => void;
  onOpen: () => void;
  onMarkRead: () => void;
  taskActions: BoundTaskAction[];
}) {
  const [copiedDetail, setCopiedDetail] = useState(false);
  const [busy, setBusy] = useState(false);
  const [merging, setMerging] = useState(false);
  const [confirmMerge, setConfirmMerge] = useState(false);
  const [actBusy, setActBusy] = useState("");
  const [actConfirm, setActConfirm] = useState("");
  const [actCopied, setActCopied] = useState("");
  const [actMsg, setActMsg] = useState("");
  const [err, setErr] = useState("");

  const pct = mcpPct(t);
  const badge = mcpBadge(t.source, t.id);
  const git = parseGitMrMeta(t);
  const canMerge = Boolean(git && git.mergeState === "open" && t.url.includes("/-/merge_requests/"));
  const doneSteps = t.steps.filter((s) => s.status === "done" || s.status === "skipped").length;
  const badgeIcon = git ? (git.mergeState === "merged" ? "gitMerge" : git.mergeState === "closed" ? "gitClosed" : "gitPr") : badge.icon;

  const matchedActions = useMemo(
    () => taskActions.filter(({ action }) => matchesAction(t, action.match)),
    [taskActions, t]
  );
  const rowActions = matchedActions.filter(({ action }) => action.placement === "row" || action.placement === "both");
  const detailActions = matchedActions.filter(({ action }) => action.placement === "detail" || action.placement === "both");

  const doRefresh = (e?: React.MouseEvent) => {
    e?.stopPropagation();
    if (busy) return;
    setBusy(true);
    setErr("");
    api.refreshMcpTask(t.id)
      .catch((er) => setErr(String(er)))
      .finally(() => setBusy(false));
  };

  const doMerge = (e?: React.MouseEvent) => {
    e?.stopPropagation();
    if (merging) return;
    if (!confirmMerge) {
      setConfirmMerge(true);
      setErr("");
      window.setTimeout(() => setConfirmMerge(false), 4000);
      return;
    }
    setConfirmMerge(false);
    setMerging(true);
    setErr("");
    api.mergeMcpMr(t.id)
      .catch((er) => setErr(String(er)))
      .finally(() => setMerging(false));
  };

  const runPluginTaskAction = (pluginId: string, action: PluginTaskAction, e?: React.MouseEvent) => {
    e?.stopPropagation();
    onMarkRead();
    const key = `${pluginId}::${action.id}`;
    if (action.copyTemplate) {
      const text = expandCopyTemplate(action.copyTemplate, t);
      api.clipCopy(text).then(() => {
        setActCopied(key);
        window.setTimeout(() => setActCopied((cur) => (cur === key ? "" : cur)), 1800);
      });
      return;
    }
    if (actBusy) return;
    if (action.confirm && actConfirm !== key) {
      setActConfirm(key);
      setErr("");
      setActMsg("");
      window.setTimeout(() => setActConfirm((cur) => (cur === key ? "" : cur)), 4000);
      return;
    }
    setActConfirm("");
    setActBusy(key);
    setErr("");
    setActMsg("");
    api.runPluginAction(pluginId, action.id, t.id)
      .then((msg) => {
        if (action.copyOutput) {
          api.clipCopy(msg).then(() => {
            setActCopied(key);
            window.setTimeout(() => setActCopied((cur) => (cur === key ? "" : cur)), 1800);
          });
        } else {
          setActMsg(msg);
        }
      })
      .catch((er) => setErr(String(er)))
      .finally(() => setActBusy(""));
  };

  const isActionChecked = (action: PluginTaskAction): boolean => {
    if (action.style !== "check") return false;
    const kw = action.label.replace(/^[○✓☐☑]\s*/, "").trim();
    return Boolean(kw) && t.steps.some((st) => st.label.includes(kw) && st.status === "done");
  };

  const renderPluginBtn = (pluginId: string, action: PluginTaskAction, inDetail: boolean) => {
    const key = `${pluginId}::${action.id}`;
    const isConfirm = actConfirm === key;
    const isCopied = actCopied === key;
    const isBusy = actBusy === key;
    const checked = isActionChecked(action);
    const baseLabel = inDetail && action.detailLabel ? action.detailLabel : action.label;
    const text = isBusy
      ? "执行中…"
      : isCopied
        ? "已复制"
        : isConfirm
          ? (action.confirmLabel || `确认${baseLabel}?`)
          : action.style === "check"
            ? (checked ? `✓ ${baseLabel.replace(/^[○✓☐☑]\s*/, "")}` : `○ ${baseLabel.replace(/^[○✓☐☑]\s*/, "")}`)
            : baseLabel;
    return (
      <button
        key={key}
        className={styleBtnClass(action.style, isConfirm, isCopied, checked)}
        disabled={Boolean(actBusy) && !action.copyTemplate}
        onClick={(e) => runPluginTaskAction(pluginId, action, e)}
        title={action.title || baseLabel}
      >
        {text}
      </button>
    );
  };

  const mrOverdue = isOverdueGitMr(t, now);
  const highlightOverdue = mrOverdue || Boolean(linkedMrOverdue);

  return (
    <div className={`tk mcp-tk ${t.state} ${open ? "open" : ""} ${isRead ? "is-read" : ""} ${selected ? "selected" : ""} ${highlightOverdue ? "mr-overdue" : ""}`}>
      <div className="mcp-row-wrap">
        {selectMode && (
          <button
            className={`mcp-sel-box ${selected ? "on" : ""}`}
            onClick={(e) => { e.stopPropagation(); onToggleSelect(); }}
            title={selected ? "取消选择" : "勾选此项"}
          >
            {selected ? "✓" : ""}
          </button>
        )}
        <button className="tk-row mcp-row" onClick={() => { if (selectMode) { onToggleSelect(); } else { onMarkRead(); onOpen(); } }}>
          <span className={`tk-tool ${badge.cls}${git?.mergeState === "merged" ? " merged" : ""}`} title={t.source || "MCP"}>
            {badgeIcon ? <Icon name={badgeIcon} size={11} strokeWidth={2.2} /> : badge.letter}
          </span>
          <span className="tk-title" data-notr title={t.title}>
            {(() => {
              const m = t.title.match(/^【([^】]+)】\s*(.*)$/);
              if (!m) return t.title;
              const tag = m[1];
              const cls = /本周|🔥/.test(tag)
                ? "hot"
                : /下周|⚡/.test(tag)
                  ? "next"
                  : /后续|未来|待评审|📅/.test(tag)
                    ? "future"
                    : /暂停|待定/.test(tag)
                      ? "muted"
                      : "info";
              return (
                <>
                  <span className={`tk-lead-tag ${cls}`}>{tag}</span>
                  <span>{m[2]}</span>
                </>
              );
            })()}
            {!git && t.source && <small className="mcp-tag">{t.source}</small>}
          </span>
          {git ? (
            <span className="mr-badges">
              <span
                className={`mr-pill ${!git.hasReviewer ? "warn" : git.approved ? "ok" : "info"}`}
                title={git.reviewerTitle}
                data-notr
              >
                <Icon name={!git.hasReviewer ? "userX" : git.approved ? "userCheck" : "user"} size={11} strokeWidth={2.2} />
                <span>{git.reviewerLabel}</span>
              </span>
              {mrOverdue && (
                <span className="mr-pill overdue" title="该 MR 已超过 5 分钟未合并" data-notr>
                  <span>超时未合并</span>
                </span>
              )}
              <span
                className={`mr-pill ${git.mergeState === "merged" ? "ok" : git.mergeState === "closed" || git.mergeState === "conflict" ? "err" : "pending"}`}
                title={git.mergeTitle}
                data-notr
              >
                <Icon name={git.mergeState === "merged" ? "gitMerge" : git.mergeState === "closed" ? "gitClosed" : "gitPr"} size={11} strokeWidth={2.2} />
                <span>{git.mergeLabel}</span>
              </span>
            </span>
          ) : (
            <span className="mr-badges">
              {linkedMrOverdue && (
                <span className="mr-pill overdue" title="该需求存在超过 5 分钟未合并的 Git MR" data-notr>
                  <span>MR超时未合并</span>
                </span>
              )}
              <span className={`tk-state ${t.state}`}>
                {t.state === "running" && <i className="tk-spin" />}
                {t.steps.length > 0 && t.state === "running"
                  ? `${doneSteps}/${t.steps.length}`
                  : pct != null && t.state === "running"
                    ? `${Math.round(pct)}%`
                    : t.state === "warning" && /待确认|等待确认|需确认|扫码/.test(`${t.detail} ${t.steps.map((x) => x.detail).join(" ")}`)
                      ? "待确认"
                      : MCP_STATE_TEXT[t.state]}
              </span>
            </span>
          )}
          <span className="muted small tk-time">{t.state === "running" && t.started ? dur(now - t.started) : ago(t.updated, now)}</span>
          {pct != null && t.state === "running" && <span className="bd-bar mcp-bar"><i style={{ width: `${pct}%` }} /></span>}
        </button>
        {canMerge && (
          <button
            className={`pill-btn mcp-merge-btn ${confirmMerge ? "confirm" : git?.approved ? "ready" : ""}`}
            disabled={merging}
            onClick={doMerge}
            title={confirmMerge ? "再次点击确认合并此 MR" : "直接通过 GitLab API 合并此 MR"}
          >
            {merging ? "合并中…" : confirmMerge ? "确认合并?" : "合并"}
          </button>
        )}
        {rowActions.map(({ pluginId, action }) => renderPluginBtn(pluginId, action, false))}
        <button className={`icon-btn mcp-ref ${busy ? "busy" : ""}`} disabled={busy} onClick={doRefresh} title="刷新此任务">
          <Icon name="refresh" size={11} />
        </button>
      </div>
      {open && (
        <div className="tk-detail">
          {t.steps.length > 0 && (
            <div className="mcp-steps">
              {t.steps.map((s, i) => (
                <div key={i} className={`mcp-step ${s.status}`}>
                  <span className="mcp-st-ic">
                    {s.status === "done" ? "✓" : s.status === "failed" ? "✕" : s.status === "skipped" ? "–" : s.status === "running" ? <i className="tk-spin" /> : "○"}
                  </span>
                  <span className="mcp-st-lbl" data-notr>{s.label}</span>
                  {s.detail && <span className="muted small mcp-st-det" data-notr>{s.detail}</span>}
                </div>
              ))}
            </div>
          )}
          {t.detail && <div className="tk-result" data-notr>{t.detail}</div>}
          {actMsg && <div className="small" style={{ color: "#30d158" }} data-notr>{actMsg}</div>}
          {err && <div className="err-text small" data-notr>{err}</div>}
          {detailActions.length > 0 && (
            <div className="pipe-actions">
              {detailActions.map(({ pluginId, action }) => renderPluginBtn(pluginId, action, true))}
            </div>
          )}
          <div className="tk-actions">
            {canMerge && (
              <button className={`pill-btn ${confirmMerge ? "mcp-merge-btn confirm" : "primary"}`} disabled={merging} onClick={() => doMerge()}>
                {merging ? "合并中…" : confirmMerge ? "确认合并 MR?" : "合并 MR"}
              </button>
            )}
            <button className="pill-btn" disabled={busy} onClick={() => doRefresh()}>{busy ? "刷新中…" : "刷新"}</button>
            {t.url && <button className="pill-btn" onClick={() => invoke("open_url", { url: t.url })}>打开链接</button>}
            {t.detail && <button className="pill-btn" onClick={() => api.clipCopy(t.detail).then(() => { setCopiedDetail(true); window.setTimeout(() => setCopiedDetail(false), 1800); })}>{copiedDetail ? "已复制" : "复制详情"}</button>}
            <button className="pill-btn" onClick={() => api.removeMcpTask(t.id)}>移除</button>
          </div>
        </div>
      )}
    </div>
  );
}

function AgentRow({ t, now, open, onOpen }: { t: AgentTask; now: number; open: boolean; onOpen: () => void }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className={`tk ${t.state} ${open ? "open" : ""}`}>
      <button className="tk-row" onClick={onOpen}>
        <span className={`tk-tool ${t.tool}`}>{t.tool === "claude" ? "C" : "X"}</span>
        <span className="tk-title" data-notr>{t.title || base(t.cwd)}</span>
        <span className={`tk-state ${t.state}`}>{t.state === "running" && <i className="tk-spin" />}{STATE_TEXT[t.state]}</span>
        <span className="muted small tk-time">{t.state === "running" && t.started ? dur(now - t.started) : ago(t.updated, now)}</span>
      </button>
      {open && (
        <div className="tk-detail">
          <div className="muted small tk-meta"><span data-notr>{t.cwd}</span>{t.state === "done" && t.started ? <> · {`用时 ${dur(t.updated - t.started)}`}</> : null}</div>
          {t.prompt && <div className="tk-prompt small" data-notr>› {t.prompt}</div>}
          {t.result ? <div className="tk-result" data-notr>{t.result}</div>
            : <div className="muted small">{t.state === "running" ? "还在运行，完成后这里会显示最后的回复" : "这一轮没有完成：可能在等你确认，或者被中断了"}</div>}
          <div className="tk-actions">
            <button className="pill-btn" onClick={() => invoke("shelf_action", { action: "open", paths: [t.cwd] })}>打开目录</button>
            {t.result && <button className="pill-btn" onClick={() => api.clipCopy(t.result).then(() => setCopied(true))}>{copied ? "已复制" : "复制结果"}</button>}
          </div>
        </div>
      )}
    </div>
  );
}

function BuildForm({ b, onDone }: { b: Build; onDone: (msg: string) => void }) {
  const [params, setParams] = useState<JobParam[] | null>(null);
  const [vals, setVals] = useState<Record<string, string>>({});
  const [err, setErr] = useState("");
  const [sending, setSending] = useState(false);
  useEffect(() => {
    invoke<JobParam[]>("jenkins_params", { job: b.job })
      .then((p) => { setParams(p); setVals(Object.fromEntries(p.map((x) => [x.name, x.kind === "choice" && !x.default ? x.choices[0] ?? "" : x.default]))); })
      .catch((e) => setErr(String(e)));
  }, [b.job]);
  const submit = () => {
    setSending(true); setErr("");
    invoke("jenkins_build", { job: b.job, params: params?.length ? vals : {} })
      .then(() => onDone("已加入构建队列"))
      .catch((e) => setErr(String(e)))
      .finally(() => setSending(false));
  };
  if (err && !params) return <div className="err-text small">{err}</div>;
  if (!params) return <div className="muted small">{"正在读取参数…"}</div>;
  const set = (k: string, v: string) => setVals({ ...vals, [k]: v });
  return (
    <form className="bd-form" onSubmit={(e) => { e.preventDefault(); submit(); }}>
      {params.map((p) => (
        <label key={p.name} className="bd-field" title={p.description}>
          <span data-notr>{p.name}</span>
          {p.kind === "boolean" ? <input type="checkbox" checked={vals[p.name] === "true"} onChange={(e) => set(p.name, String(e.target.checked))} />
            : p.kind === "choice" ? <select value={vals[p.name]} onChange={(e) => set(p.name, e.target.value)}>{p.choices.map((c) => <option key={c}>{c}</option>)}</select>
            : p.kind === "text" ? <textarea rows={2} value={vals[p.name]} onChange={(e) => set(p.name, e.target.value)} />
            : <input type={p.kind === "password" ? "password" : "text"} value={vals[p.name]} onChange={(e) => set(p.name, e.target.value)} />}
        </label>
      ))}
      {!params.length && <div className="muted small">{"这个任务没有参数"}</div>}
      {err && <div className="err-text small">{err}</div>}
      <div className="tk-actions"><button className="pill-btn primary" type="submit" disabled={sending}>{sending ? "提交中…" : "开始构建"}</button></div>
    </form>
  );
}

function BuildRow({ b, now, open, onOpen }: { b: Build; now: number; open: boolean; onOpen: () => void }) {
  const pct = b.state === "building" && b.estimated > 0 ? Math.min(99, ((now - b.started) / b.estimated) * 100) : null;
  const [form, setForm] = useState(false);
  const [msg, setMsg] = useState("");
  return (
    <div className={`bd-wrap ${open ? "open" : ""}`}>
      <button className="bd" onClick={onOpen}>
        <i className={`bd-dot ${b.state}`} style={{ background: BUILD_COLOR[b.state] }} />
        <span className="bd-name"><span data-notr>{b.job}</span>{b.number ? <small className="muted"> #{b.number}</small> : null}{b.mine && <small className="bd-mine">{"我"}</small>}</span>
        <span className="bd-st small" style={{ color: BUILD_COLOR[b.state] }}>{b.error ? b.error : BUILD_TEXT[b.state]}</span>
        <span className="muted small">{b.state === "building" ? (pct != null ? `${Math.round(pct)}%` : dur(now - b.started)) : b.updated ? ago(b.updated, now) : ""}</span>
        {pct != null && <span className="bd-bar"><i style={{ width: `${pct}%` }} /></span>}
      </button>
      {open && b.state !== "error" && (
        <div className="bd-detail">
          {b.started > 0 && <div className="muted small">{b.state === "building" ? `已运行 ${dur(now - b.started)}` : `用时 ${dur(b.duration)}`}</div>}
          <div className="tk-actions">
            <button className="pill-btn" onClick={() => setForm(!form)}>{form ? "收起" : "构建…"}</button>
            {b.url && <button className="pill-btn" onClick={() => invoke("open_url", { url: b.url })}>打开页面</button>}
          </div>
          {msg && <div className="small" style={{ color: "#30d158" }}>{msg}</div>}
          {form && <BuildForm b={b} onDone={(m) => { setMsg(m); setForm(false); }} />}
        </div>
      )}
    </div>
  );
}

const MCP_PAGE_SIZE = 10;

function matchesPluginTab(t: McpTask, pt: PluginTab): boolean {
  const s = (t.source || "").toLowerCase();
  const id = (t.id || "").toLowerCase();
  if (pt.sources.some((x) => x.toLowerCase() === s)) return true;
  if (pt.idPrefixes.some((p) => id.startsWith(p.toLowerCase()))) return true;
  return false;
}

function matchesSubTabDirect(t: McpTask, st: PluginSubTab): boolean {
  const hasAny =
    Boolean(st.titleContains) ||
    Boolean(st.detailContains) ||
    st.sources.length > 0 ||
    st.idPrefixes.length > 0;
  if (!hasAny) return false;
  if (st.titleContains && !matchPipeExpr(t.title || "", st.titleContains)) return false;
  if (st.detailContains && !matchPipeExpr(t.detail || "", st.detailContains)) return false;
  if (st.sources.length > 0 && !st.sources.some((x) => x.toLowerCase() === (t.source || "").toLowerCase())) return false;
  if (st.idPrefixes.length > 0 && !st.idPrefixes.some((p) => (t.id || "").toLowerCase().startsWith(p.toLowerCase()))) return false;
  return true;
}

function resolveSubTabId(t: McpTask, subTabs: PluginSubTab[]): string {
  for (const st of subTabs) {
    if (!st.fallback && matchesSubTabDirect(t, st)) return st.id;
  }
  const fb = subTabs.find((st) => st.fallback);
  return fb ? fb.id : "";
}

function reconcileTabOrder(validIds: string[]): string[] {
  try {
    const raw = JSON.parse(localStorage.getItem("mcp-tab-order") || "[]");
    if (Array.isArray(raw)) {
      const kept = raw.filter((id): id is string => typeof id === "string" && validIds.includes(id));
      for (const id of validIds) {
        if (!kept.includes(id)) kept.push(id);
      }
      return kept;
    }
  } catch {
    // ignore invalid storage
  }
  return validIds;
}

function loadReadMap(): Record<string, string> {
  try {
    const raw = JSON.parse(localStorage.getItem("mcp-read-map") || "{}");
    return raw && typeof raw === "object" ? raw : {};
  } catch {
    return {};
  }
}

export function McpTasksPage() {
  const { mcpTasks, plugins, cfg, now } = useData();
  const [open, setOpen] = useState<string | null>(null);
  const [readMap, setReadMap] = useState<Record<string, string>>(loadReadMap);
  const [tab, setTab] = useState<string>("all");
  const [subTab, setSubTab] = useState<string>("all");
  const [query, setQuery] = useState<string>("");
  const [searchOpen, setSearchOpen] = useState<boolean>(false);
  const [selectMode, setSelectMode] = useState<boolean>(false);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [batchCopied, setBatchCopied] = useState<number>(0);
  const [batchBusy, setBatchBusy] = useState<string>("");
  const [batchConfirm, setBatchConfirm] = useState<string>("");
  const [batchMsg, setBatchMsg] = useState<string>("");
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [dragTab, setDragTab] = useState<string | null>(null);
  const [page, setPage] = useState(1);
  const [headerBusy, setHeaderBusy] = useState("");
  const [headerCopied, setHeaderCopied] = useState("");
  const [headerOutput, setHeaderOutput] = useState<{ title: string; text: string } | null>(null);
  const [headerErr, setHeaderErr] = useState("");
  const listRef = useRef<HTMLDivElement>(null);
  const draggedRef = useRef(false);
  const n = now.getTime() / 1000;
  const hasDoneMcp = mcpTasks.some((t) => t.state !== "running" && t.state !== "pending");
  const port = cfg.mcp?.port || 17865;

  const enabledPlugins = useMemo(() => plugins.filter((p) => p.enabled), [plugins]);
  const pluginTabs = useMemo(() => enabledPlugins.flatMap((p) => p.tabs), [enabledPlugins]);
  const headerActions = useMemo<BoundHeaderAction[]>(
    () => enabledPlugins.flatMap((p) => p.headerActions.map((action) => ({ pluginId: p.id, action }))),
    [enabledPlugins]
  );
  const taskActions = useMemo<BoundTaskAction[]>(
    () => enabledPlugins.flatMap((p) => p.taskActions.map((action) => ({ pluginId: p.id, action }))),
    [enabledPlugins]
  );

  const defaultTabIds = useMemo(() => ["all", "other", ...pluginTabs.map((pt) => pt.id)], [pluginTabs]);
  const [tabOrder, setTabOrder] = useState<string[]>(() => reconcileTabOrder(defaultTabIds));

  useEffect(() => {
    setTabOrder((prev) => {
      const merged = prev.filter((id) => defaultTabIds.includes(id));
      for (const id of defaultTabIds) {
        if (!merged.includes(id)) merged.push(id);
      }
      return reconcileTabOrder(merged);
    });
    setTab((cur) => (defaultTabIds.includes(cur) ? cur : "all"));
  }, [defaultTabIds]);

  useEffect(() => {
    const onFocusSearch = () => {
      setTab("all");
      setSubTab("all");
      setSearchOpen(true);
      setPage(1);
      window.setTimeout(() => {
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      }, 20);
    };
    window.addEventListener("notchdeck-mcp-search", onFocusSearch);
    return () => window.removeEventListener("notchdeck-mcp-search", onFocusSearch);
  }, []);

  const taskCategory = (t: McpTask): string => {
    for (const pt of pluginTabs) {
      if (matchesPluginTab(t, pt)) return pt.id;
    }
    return "other";
  };

  const excludedBadgeTabs = useMemo(
    () => new Set(pluginTabs.filter((pt) => pt.excludeFromAllBadge).map((pt) => pt.id)),
    [pluginTabs]
  );

  const isPending = (t: McpTask) => t.state !== "done";
  const tabMeta: Record<string, { label: string; unfinished: number }> = {
    all: {
      label: "全部",
      unfinished: mcpTasks.filter((t) => !excludedBadgeTabs.has(taskCategory(t)) && isPending(t)).length,
    },
    other: {
      label: "进行中",
      unfinished: mcpTasks.filter((t) => taskCategory(t) === "other" && isPending(t)).length,
    },
  };
  for (const pt of pluginTabs) {
    tabMeta[pt.id] = {
      label: pt.label,
      unfinished: mcpTasks.filter((t) => taskCategory(t) === pt.id && isPending(t)).length,
    };
  }
  const tabs = tabOrder.filter((id) => id in tabMeta).map((id) => ({ id, ...tabMeta[id] }));

  const onTabPointerDown = (id: string) => (e: React.PointerEvent<HTMLButtonElement>) => {
    if (e.button !== 0) return;
    const startX = e.clientX;
    let moved = false;
    draggedRef.current = false;
    const onMove = (ev: PointerEvent) => {
      if (!moved && Math.abs(ev.clientX - startX) < 6) return;
      if (!moved) {
        moved = true;
        draggedRef.current = true;
        setDragTab(id);
      }
      const hit = document.elementsFromPoint(ev.clientX, ev.clientY)
        .find((el) => el instanceof HTMLElement && el.dataset.tabId) as HTMLElement | undefined;
      const targetId = hit?.dataset.tabId;
      if (targetId && targetId !== id) {
        setTabOrder((prev) => {
          const from = prev.indexOf(id);
          const to = prev.indexOf(targetId);
          if (from < 0 || to < 0 || from === to) return prev;
          const next = [...prev];
          next.splice(from, 1);
          next.splice(to, 0, id);
          localStorage.setItem("mcp-tab-order", JSON.stringify(next));
          return next;
        });
      }
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      setDragTab(null);
      if (moved) {
        window.setTimeout(() => { draggedRef.current = false; }, 0);
      }
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  const runHeaderAction = (pluginId: string, action: PluginHeaderAction) => {
    const key = `${pluginId}::${action.id}`;
    if (headerBusy) return;
    setHeaderBusy(key);
    setHeaderErr("");
    api.runPluginAction(pluginId, action.id)
      .then((txt) => {
        if (action.previewOutput) {
          setHeaderOutput({ title: action.label, text: txt });
        }
        if (action.copyOutput) {
          return api.clipCopy(txt).then(() => {
            setHeaderCopied(key);
            window.setTimeout(() => setHeaderCopied((cur) => (cur === key ? "" : cur)), 2500);
          });
        }
      })
      .catch((er) => setHeaderErr(String(er)))
      .finally(() => setHeaderBusy(""));
  };

  const activePluginTab = useMemo(() => pluginTabs.find((pt) => pt.id === tab) ?? null, [pluginTabs, tab]);
  const activeSubTabs = activePluginTab?.subTabs ?? [];
  useEffect(() => {
    setSubTab("all");
  }, [tab]);

  const qNorm = query.trim().toLowerCase();
  const pageSize = Math.max(MCP_PAGE_SIZE, Math.floor(((cfg.panel?.height || 260) - (activeSubTabs.length ? 128 : 96)) / 30));
  const overdueStoryIds = useMemo(() => {
    const ids = new Set<number>();
    for (const t of mcpTasks) {
      if (isOverdueGitMr(t, n)) {
        const sid = extractStoryId(t);
        if (sid > 0) ids.add(sid);
      }
    }
    return ids;
  }, [mcpTasks, n]);

  const tabFiltered = useMemo(() => {
    const isUrgent = (t: McpTask) => {
      if (isOverdueGitMr(t, n)) return true;
      const sid = extractStoryId(t);
      return sid > 0 && overdueStoryIds.has(sid);
    };
    const cmpByPriorityAndId = (a: McpTask, b: McpTask) => {
      const aUrgent = isUrgent(a) ? 0 : 1;
      const bUrgent = isUrgent(b) ? 0 : 1;
      if (aUrgent !== bUrgent) return aUrgent - bUrgent;
      const aSid = extractStoryId(a);
      const bSid = extractStoryId(b);
      if (aSid !== bSid) return bSid - aSid;
      const idCmp = b.id.localeCompare(a.id);
      if (idCmp !== 0) return idCmp;
      return b.updated - a.updated;
    };

    if (tab === "all") return [...mcpTasks].sort(cmpByPriorityAndId);
    const list = mcpTasks.filter((t) => taskCategory(t) === tab);
    if (activeSubTabs.length > 0) {
      const rankOf = (t: McpTask) => {
        const sid = resolveSubTabId(t, activeSubTabs);
        const idx = activeSubTabs.findIndex((st) => st.id === sid);
        return idx >= 0 ? idx : activeSubTabs.length;
      };
      return [...list].sort((a, b) => {
        const aUrgent = isUrgent(a) ? 0 : 1;
        const bUrgent = isUrgent(b) ? 0 : 1;
        if (aUrgent !== bUrgent) return aUrgent - bUrgent;
        const aDone = a.state === "done" ? 1 : 0;
        const bDone = b.state === "done" ? 1 : 0;
        if (aDone !== bDone) return aDone - bDone;
        const r = rankOf(a) - rankOf(b);
        if (r !== 0) return r;
        const aSid = extractStoryId(a);
        const bSid = extractStoryId(b);
        if (aSid !== bSid) return bSid - aSid;
        return b.updated - a.updated;
      });
    }
    return [...list].sort(cmpByPriorityAndId);
  }, [mcpTasks, tab, activeSubTabs, pluginTabs, overdueStoryIds, n]);
  const subFiltered = activeSubTabs.length > 0 && subTab !== "all"
    ? tabFiltered.filter((t) => resolveSubTabId(t, activeSubTabs) === subTab)
    : tabFiltered;
  const filtered = qNorm
    ? subFiltered.filter((t) => `${t.id} ${t.title} ${t.detail} ${t.source}`.toLowerCase().includes(qNorm))
    : subFiltered;
  const totalPages = Math.max(1, Math.ceil(filtered.length / pageSize));
  const curPage = Math.min(page, totalPages);
  const shown = filtered.slice((curPage - 1) * pageSize, curPage * pageSize);

  const markRead = (t: McpTask) => {
    setReadMap((prev) => {
      if (prev[t.id] === t.state) return prev;
      const next = { ...prev, [t.id]: t.state };
      try { localStorage.setItem("mcp-read-map", JSON.stringify(next)); } catch { /* ignore */ }
      return next;
    });
  };

  const toggleSelect = (id: string) => {
    setSelectedIds((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const copySelectedBatch = () => {
    const picked = selectedIds
      .map((id) => mcpTasks.find((t) => t.id === id))
      .filter((t): t is McpTask => Boolean(t));
    if (!picked.length) return;
    const lineTpl = activePluginTab?.batchCopyLineTemplate?.trim() || "";
    const header = activePluginTab?.batchCopyHeader?.trim() || "";
    const lines = picked.map((t) => {
      if (lineTpl) return expandCopyTemplate(lineTpl, t) || t.title;
      const copyAct = taskActions.find(({ action }) => action.copyTemplate && matchesAction(t, action.match));
      const txt = copyAct ? expandCopyTemplate(copyAct.action.copyTemplate, t) : t.title;
      return txt || t.title;
    });
    const out = header ? `${header}\n${lines.join("\n")}` : lines.join("\n");
    api.clipCopy(out).then(() => {
      setBatchCopied(picked.length);
      window.setTimeout(() => setBatchCopied(0), 2200);
    });
  };

  const activeTabOwner = useMemo(() => {
    for (const p of enabledPlugins) {
      const pt = p.tabs.find((x) => x.id === tab);
      if (pt) return { pluginId: p.id, tab: pt };
    }
    return null;
  }, [enabledPlugins, tab]);

  const runBatchAction = (actionId: string, confirmNeeded?: boolean) => {
    if (!activeTabOwner || !selectedIds.length || batchBusy) return;
    if (confirmNeeded && batchConfirm !== actionId) {
      setBatchConfirm(actionId);
      setBatchMsg("");
      setHeaderErr("");
      window.setTimeout(() => setBatchConfirm((cur) => (cur === actionId ? "" : cur)), 4000);
      return;
    }
    setBatchConfirm("");
    setBatchBusy(actionId);
    setBatchMsg("");
    setHeaderErr("");
    api.runPluginBatchAction(activeTabOwner.pluginId, activeTabOwner.tab.id, actionId, selectedIds)
      .then((msg) => {
        setBatchMsg(msg);
        setSelectedIds([]);
        window.setTimeout(() => setBatchMsg(""), 4000);
      })
      .catch((er) => setHeaderErr(String(er)))
      .finally(() => setBatchBusy(""));
  };

  const goPage = (next: number) => {
    const clamped = Math.max(1, Math.min(totalPages, next));
    if (clamped === curPage) return;
    setPage(clamped);
    setOpen(null);
    if (listRef.current) listRef.current.scrollTop = 0;
  };
  const goTabByDelta = (delta: number) => {
    const idx = tabs.findIndex((x) => x.id === tab);
    if (idx < 0 || tabs.length <= 1) return;
    const nextIdx = (idx + delta + tabs.length) % tabs.length;
    const nextId = tabs[nextIdx].id;
    setTab(nextId);
    setPage(1);
    setOpen(null);
    if (listRef.current) listRef.current.scrollTop = 0;
    window.setTimeout(() => {
      document.querySelector<HTMLElement>(`.mcp-tab[data-tab-id="${CSS.escape(nextId)}"]`)?.scrollIntoView({ behavior: "smooth", inline: "nearest", block: "nearest" });
    }, 0);
  };

  const onListPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    if ((e.target as HTMLElement).closest("input, textarea, pre, select")) return;
    const x0 = e.clientX, y0 = e.clientY;
    let dx = 0, swiping = false, cancelled = false;
    const el = listRef.current;
    const move = (ev: PointerEvent) => {
      dx = ev.clientX - x0;
      const dy = ev.clientY - y0;
      if (!swiping && !cancelled) {
        if (Math.abs(dy) > 10 && Math.abs(dy) > Math.abs(dx)) cancelled = true;
        else if (Math.abs(dx) > 12) swiping = true;
      }
      if (swiping && el) {
        el.style.transition = "none";
        el.style.transform = `translateX(${dx * 0.35}px)`;
        el.style.opacity = String(1 - Math.min(0.4, Math.abs(dx) / 360));
      }
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      if (el) { el.style.transition = ""; el.style.transform = ""; el.style.opacity = ""; }
      if (!swiping) return;
      const swallow = (ce: MouseEvent) => { ce.stopPropagation(); ce.preventDefault(); };
      window.addEventListener("click", swallow, { capture: true, once: true });
      window.setTimeout(() => window.removeEventListener("click", swallow, { capture: true }), 80);
      if (Math.abs(dx) > 55) goTabByDelta(dx < 0 ? 1 : -1);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  const headSlot = typeof document !== "undefined" ? document.getElementById("p-head-slot") : null;
  const toolsNode = (
    <div className="mcp-tools">
      {searchOpen || query ? (
        <div className="mcp-search">
          <input
            ref={searchInputRef}
            value={query}
            onChange={(e) => { setQuery(e.target.value); setPage(1); }}
            onKeyDown={(e) => { if (e.key === "Escape") { setQuery(""); setSearchOpen(false); } }}
            placeholder="搜索 #编号 / 关键词"
          />
          <button
            className="mcp-search-clr"
            onClick={() => { setQuery(""); setSearchOpen(false); setPage(1); }}
            title="关闭搜索"
          >
            ×
          </button>
        </div>
      ) : (
        <button
          className="icon-btn mcp-search-toggle"
          onClick={() => {
            setSearchOpen(true);
            window.setTimeout(() => searchInputRef.current?.focus(), 0);
          }}
          title="搜索任务（#编号 / 关键词 · ⌘⇧K）"
        >
          <Icon name="search" size={12} />
        </button>
      )}
      <button
        className={`pill-btn mcp-multi-btn ${selectMode ? "on" : ""}`}
        onClick={() => {
          if (selectMode) {
            setSelectMode(false);
            setSelectedIds([]);
          } else {
            setSelectMode(true);
            setOpen(null);
          }
        }}
        title="开启多选模式，勾选多条任务后一键批量操作或批量复制"
      >
        {selectMode ? "退出多选" : "多选"}
      </button>
      {headerActions.map(({ pluginId, action }) => {
        const key = `${pluginId}::${action.id}`;
        const isBusy = headerBusy === key;
        const isCopied = headerCopied === key;
        return (
          <button
            key={key}
            className={`pill-btn mcp-report-btn ${isCopied ? "ok" : ""}`}
            disabled={Boolean(headerBusy)}
            onClick={() => runHeaderAction(pluginId, action)}
            title={action.title || action.label}
          >
            {isBusy ? "执行中…" : isCopied ? `已复制${action.label}` : action.label}
          </button>
        );
      })}
      {hasDoneMcp && <button className="pill-btn mcp-clear-btn" onClick={() => api.clearMcpTasks(false)}>清空已完成</button>}
    </div>
  );

  return (
    <div className="tasks mcp-page no-swipe" onWheel={(e) => e.stopPropagation()}>
      {headSlot ? createPortal(toolsNode, headSlot) : null}
      <div className="mcp-tabs">
        <div className="mcp-tab-list">
          {tabs.map((x) => (
            <button
              key={x.id}
              data-tab-id={x.id}
              className={`mcp-tab ${tab === x.id ? "on" : ""} ${dragTab === x.id ? "dragging" : ""}`}
              onPointerDown={onTabPointerDown(x.id)}
              onClick={() => {
                if (draggedRef.current) return;
                setTab(x.id); setPage(1); setOpen(null); if (listRef.current) listRef.current.scrollTop = 0;
              }}
              title="拖动可调整 Tab 顺序"
            >
              <span>{x.label}</span>
              {x.unfinished > 0 && <i className="mcp-tab-badge">{x.unfinished}</i>}
            </button>
          ))}
        </div>
        {!headSlot && toolsNode}
      </div>
      {activeSubTabs.length > 0 && (
        <div className="mcp-subtabs">
          <button
            className={`mcp-subtab ${subTab === "all" ? "on" : ""}`}
            onClick={() => { setSubTab("all"); setPage(1); setOpen(null); if (listRef.current) listRef.current.scrollTop = 0; }}
          >
            <span>全部</span>
            <i className="mcp-subtab-cnt">{tabFiltered.filter(isPending).length}</i>
          </button>
          {activeSubTabs.map((st) => {
            const cnt = tabFiltered.filter((t) => resolveSubTabId(t, activeSubTabs) === st.id && isPending(t)).length;
            const total = tabFiltered.filter((t) => resolveSubTabId(t, activeSubTabs) === st.id).length;
            return (
              <button
                key={st.id}
                className={`mcp-subtab ${subTab === st.id ? "on" : ""}`}
                onClick={() => { setSubTab(st.id); setPage(1); setOpen(null); if (listRef.current) listRef.current.scrollTop = 0; }}
                title={`共 ${total} 条，未完成 ${cnt} 条`}
              >
                <span>{st.label}</span>
                {total > 0 && <i className={`mcp-subtab-cnt ${cnt > 0 ? "active" : ""}`}>{cnt > 0 ? cnt : total}</i>}
              </button>
            );
          })}
        </div>
      )}
      {selectMode && (
        <div className="mcp-batch-bar">
          <span className="small muted">{`已选 ${selectedIds.length} 项`}</span>
          <button
            className="pill-btn"
            onClick={() => {
              const pageIds = shown.map((t) => t.id);
              const allOn = pageIds.length > 0 && pageIds.every((id) => selectedIds.includes(id));
              setSelectedIds((prev) =>
                allOn ? prev.filter((id) => !pageIds.includes(id)) : Array.from(new Set([...prev, ...pageIds]))
              );
            }}
          >
            {shown.length > 0 && shown.every((t) => selectedIds.includes(t.id)) ? "取消本页全选" : "全选本页"}
          </button>
          {selectedIds.length > 0 && (
            <button className="pill-btn" onClick={() => setSelectedIds([])}>清空勾选</button>
          )}
          <span className="grow" />
          {batchMsg && <span className="small" style={{ color: "#30d158" }} data-notr>{batchMsg}</span>}
          {(activeTabOwner?.tab.batchActions || []).map((ba) => {
            const isBusy = batchBusy === ba.id;
            const isConfirm = batchConfirm === ba.id;
            const cls = ba.style === "green"
              ? `pill-btn mcp-finish-btn ${isConfirm ? "confirm" : ""}`
              : ba.style === "blue"
                ? `pill-btn mcp-deploy-btn ${isConfirm ? "confirm" : ""}`
                : `pill-btn ${isConfirm ? "primary" : ""}`;
            return (
              <button
                key={ba.id}
                className={cls}
                disabled={!selectedIds.length || Boolean(batchBusy)}
                onClick={() => runBatchAction(ba.id, ba.confirm)}
                title={ba.title || ba.label}
              >
                {isBusy ? "执行中…" : isConfirm ? (ba.confirmLabel || `确认${ba.label}?`) : `${ba.label} (${selectedIds.length})`}
              </button>
            );
          })}
          <button
            className={`pill-btn primary ${batchCopied ? "mcp-copy-btn ok" : ""}`}
            disabled={!selectedIds.length}
            onClick={copySelectedBatch}
            title="按顺序拼接每条任务的复制指令（换行分隔）并复制到剪贴板"
          >
            {batchCopied ? `已复制 ${batchCopied} 条` : `批量复制 (${selectedIds.length})`}
          </button>
        </div>
      )}
      {headerErr && <div className="err-text small" style={{ padding: "0 4px" }} data-notr>{headerErr}</div>}
      {headerOutput && (
        <div className="mcp-report-box">
          <div className="mcp-report-head">
            <span>{`${headerOutput.title}（已自动复制到剪贴板，可直接粘贴）`}</span>
            <div className="mcp-report-acts">
              <button className="pill-btn" onClick={() => api.clipCopy(headerOutput.text).then(() => { setHeaderCopied("drawer"); window.setTimeout(() => setHeaderCopied(""), 1800); })}>
                {headerCopied === "drawer" ? "已复制" : "再复制"}
              </button>
              <button className="pill-btn" onClick={() => setHeaderOutput(null)}>收起</button>
            </div>
          </div>
          <pre className="mcp-report-pre" data-notr>{headerOutput.text}</pre>
        </div>
      )}
      <div className="tk-list scroll" ref={listRef} onPointerDown={onListPointerDown}>
        {shown.map((t) => (
          <McpTaskRow
            key={t.id}
            t={t}
            now={n}
            open={open === t.id}
            isRead={readMap[t.id] === t.state}
            linkedMrOverdue={!parseGitMrMeta(t) && extractStoryId(t) > 0 && overdueStoryIds.has(extractStoryId(t))}
            selectMode={selectMode}
            selected={selectedIds.includes(t.id)}
            onToggleSelect={() => toggleSelect(t.id)}
            onOpen={() => setOpen(open === t.id ? null : t.id)}
            onMarkRead={() => markRead(t)}
            taskActions={taskActions}
          />
        ))}
        {!filtered.length && (
          <div className="empty">
            {tab === "all" ? "还没有 MCP 任务" : `「${tabs.find((x) => x.id === tab)?.label}」暂无记录`}
            <small>{`通过 MCP (http://127.0.0.1:${port}/mcp) 推送任务，或在设置 › 插件中启用扩展`}</small>
          </div>
        )}
      </div>
      {totalPages > 1 && (
        <div className="mcp-pager">
          <button className="pill-btn" disabled={curPage <= 1} onClick={() => goPage(curPage - 1)}>上一页</button>
          <span className="muted small">{`第 ${curPage} / ${totalPages} 页 · 共 ${filtered.length} 条`}</span>
          <button className="pill-btn" disabled={curPage >= totalPages} onClick={() => goPage(curPage + 1)}>下一页</button>
        </div>
      )}
    </div>
  );
}

export function TasksPage() {
  const { agents, builds, setBuilds, cfg, now } = useData();
  const [open, setOpen] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [openB, setOpenB] = useState<string | null>(null);
  const n = now.getTime() / 1000;
  const jenkins = cfg.jenkins?.enabled && cfg.jenkins.url;
  const refresh = () => { setBusy(true); invoke<Build[]>("refresh_builds").then(setBuilds).finally(() => setBusy(false)); };
  return (
    <div className={`tasks ${jenkins ? "two" : ""}`}>
      <div className="tk-list scroll">
        {agents.map((t) => <AgentRow key={t.id} t={t} now={n} open={open === t.id} onOpen={() => setOpen(open === t.id ? null : t.id)} />)}
        {!agents.length && <div className="empty">最近 24 小时没有 Claude Code / Codex 任务<small>直接读取本机的会话记录，不需要额外配置</small></div>}
      </div>
      {jenkins ? (
        <div className="bd-list scroll">
          <div className="bd-head"><b>Jenkins</b><span className="grow" /><button className="icon-btn" disabled={busy} onClick={refresh} title="刷新"><Icon name="refresh" size={12} /></button></div>
          {builds.map((b) => <BuildRow key={b.job} b={b} now={n} open={openB === b.job} onOpen={() => setOpenB(openB === b.job ? null : b.job)} />)}
          {!builds.length && <div className="muted small pad">没有找到与你相关的构建；可以在 设置 › 任务 中手动添加</div>}
        </div>
      ) : null}
    </div>
  );
}

/** Collapsed-island item: running agents / builds / MCP tasks. */
export function tasksSummary(agents: AgentTask[], builds: Build[], mcpTasks: McpTask[] = []): { running: number; failed: number } {
  return {
    running: agents.filter((t) => t.state === "running").length + builds.filter((b) => b.state === "building").length + mcpTasks.filter((t) => t.state === "running").length,
    failed: builds.filter((b) => b.state === "failure").length + mcpTasks.filter((t) => t.state === "failed").length,
  };
}
