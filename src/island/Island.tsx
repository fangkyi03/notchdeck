import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/api";
import { fmtClock, fmtDate } from "../lib/format";
import { Icon } from "../lib/icons";
import { applySkin } from "../lib/themes";
import { HAS_MESSAGES, PAGE_META, type Dock, type PageId } from "../lib/types";
import { Compact } from "./Compact";
import { useData } from "./data";
import { AiPage } from "./pages/Ai";
import { MessagesPage } from "./pages/Messages";
import { ShelfPage } from "./pages/Shelf";
import { TranslatePage } from "./pages/Translate";
import { CalendarPage, WaterPage } from "./pages/Calendar";
import { DevicesPage } from "./pages/Devices";
import { McpTasksPage, TasksPage } from "./pages/Tasks";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { DetailsPage } from "./pages/Details";
import { ClipboardPage, FocusPage, TodoPage, WeatherPage } from "./pages/Daily";
import { MonitorPage } from "./pages/Monitor";
import { MusicPage } from "./pages/Music";

const PILL_H = 32;
const SIDE_W = 34;
const SHOULDER = 10;
const CAPSULE_GAP = 8;
const COLLAPSE_MS = 280;

const PAGES: Record<PageId, () => JSX.Element | null> = {
  mcp: McpTasksPage, tasks: TasksPage, devices: DevicesPage, calendar: CalendarPage, water: WaterPage, translate: TranslatePage, shelf: ShelfPage, messages: MessagesPage, ai: AiPage, details: DetailsPage, music: MusicPage, monitor: MonitorPage, todo: TodoPage, focus: FocusPage, clipboard: ClipboardPage, weather: WeatherPage,
};

export function Island() {
  const d = useData();
  const { cfg, setCfg, now } = d;
  const [expanded, setExpanded] = useState(false);
  const [popover, setPopover] = useState(false);
  const [popoverClosing, setPopoverClosing] = useState(false);
  const popoverRef = useRef(false);
  popoverRef.current = popover;
  const holdHover = useRef(false);
  const [compactW, setCompactW] = useState(160);
  const [compactH, setCompactH] = useState(120);
  const [tucked, setTucked] = useState(false);
  const lastActive = useRef(Date.now());
  const [pos, setPos] = useState(cfg.position);
  const [panel, setPanel] = useState(cfg.panel);
  const [page, setPage] = useState<PageId>(() => (localStorage.getItem("page") as PageId) || "ai");
  const compactRef = useRef<HTMLDivElement>(null);
  const timers = useRef<{ open?: number; close?: number; shrink?: number }>({});
  const busy = useRef(false); // dragging / resizing
  const expandedRef = useRef(false);
  expandedRef.current = expanded;
  const toastOpen = Boolean(d.mcpToast) && !expanded;
  const toastOpenRef = useRef(false);
  toastOpenRef.current = toastOpen;
  const mcpRunning = d.mcpTasks.some((t) => t.state === "running");
  const mcpWarning = !mcpRunning && d.mcpTasks.some((t) => t.state === "warning");

  useEffect(() => { applySkin(cfg); }, [cfg]);
  useEffect(() => setPos(cfg.position), [cfg.position]);
  useEffect(() => setPanel(cfg.panel), [cfg.panel]);

  const pages = cfg.pages.filter((p) => p.enabled && (HAS_MESSAGES || p.id !== "messages")).map((p) => p.id);
  const curPage = pages.includes(page) ? page : pages[0] ?? "ai";

  /* ---------------- geometry ---------------- */
  const dock: Dock = pos.dock ?? "top";
  const side = dock === "left" || dock === "right";
  const bottom = dock === "bottom";
  const floating = !side && !bottom && (cfg.shape === "capsule" || pos.y > 0);
  const y = side || bottom ? pos.y : cfg.shape === "capsule" ? Math.max(pos.y, CAPSULE_GAP) : pos.y;
  const shoulder = side || bottom || floating ? 0 : SHOULDER;
  // Indicator-bar shape: always just a thin line while collapsed.
  const lineMode = cfg.shape === "line";
  const s = cfg.scale;
  const horiz = { w: cfg.compact.autoWidth ? Math.max(120, compactW) : cfg.compact.width, h: PILL_H };
  const vert = { w: SIDE_W, h: Math.max(80, compactH) };
  // Idle-tucked: a thin line along the edge; hovering it brings the island back.
  const line = side ? { w: 6, h: Math.max(60, vert.h * 0.6) } : { w: Math.max(90, horiz.w * 0.5), h: 6 };
  const toastBox = { w: 396, h: 74 };
  const collapsed = toastOpen ? toastBox : tucked || lineMode ? line : side ? vert : horiz;
  const body = expanded ? { w: panel.width, h: panel.height } : collapsed;

  const winSize = useCallback((b: { w: number; h: number }) => ({ w: (b.w + shoulder * 2) * s, h: b.h * s }), [shoulder, s]);

  const place = useCallback(async (b: { w: number; h: number }, p = { x: pos.x, y }) => {
    const w = winSize(b);
    return api.place(w.w, w.h, p.x, p.y, dock);
  }, [winSize, pos.x, y, dock]);

  // Measure the compact row after every render. Grow immediately, but only shrink
  // after the content has stayed narrower for a while, so ticking numbers don't
  // make the island breathe. Widths are rounded up to 8px steps.
  const [replace, setReplace] = useState(0);
  const shrinkTimer = useRef<number>();
  const measure = () => {
    const h = Math.ceil((compactRef.current?.offsetHeight ?? 0) / 8) * 8;
    if (side && h && h !== compactH) setCompactH(h);
    const raw = compactRef.current?.offsetWidth ?? 0;
    if (!raw || side) return;
    const w = Math.ceil(raw / 8) * 8;
    if (w > compactW) {
      clearTimeout(shrinkTimer.current);
      shrinkTimer.current = undefined;
      setCompactW(w);
    } else if (w < compactW - 8 && !shrinkTimer.current) {
      shrinkTimer.current = window.setTimeout(() => {
        shrinkTimer.current = undefined;
        setCompactW(Math.ceil((compactRef.current?.offsetWidth ?? w) / 8) * 8);
      }, 3000);
    } else if (w >= compactW - 8 && shrinkTimer.current) {
      clearTimeout(shrinkTimer.current);
      shrinkTimer.current = undefined;
    }
  };
  const measureRef = useRef(measure);
  measureRef.current = measure;
  useLayoutEffect(() => measure());
  // Content can also change size outside React renders (images and fonts loading,
  // translated text), so watch the row itself; otherwise the window stays too
  // small until the next mouse move re-renders.
  useEffect(() => {
    const el = compactRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => measureRef.current());
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Keep the window sized to the collapsed pill (debounced via the shrink timer when collapsing).
  useEffect(() => {
    if (!expanded && !popover && !busy.current) {
      clearTimeout(timers.current.shrink);
      timers.current.shrink = window.setTimeout(() => place(collapsed), expandedRef.current ? 0 : 0);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [collapsed.w, collapsed.h, expanded, popover, shoulder, s, y, dock, replace]);

  useEffect(() => {
    const un1 = listen<boolean>("popover-mode", ({ payload }) => {
      clearTimeout(timers.current.open);
      clearTimeout(timers.current.close);
      clearTimeout(timers.current.shrink);
      setPopoverClosing(false);
      setPopover(payload);
      setExpanded(payload);
    });
    const un2 = listen<boolean>("popover-closing", () => {
      setPopoverClosing(true);
    });
    return () => { un1.then((f) => f()); un2.then((f) => f()); };
  }, []);

  useEffect(() => {
    if (expanded) d.checkUpdate(false);
  }, [expanded, d.checkUpdate]);

  useEffect(() => { place(collapsed).then(() => api.show()); /* first paint */ // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /* ---------------- expand / collapse ---------------- */
  const expand = useCallback(async () => {
    clearTimeout(timers.current.close);
    clearTimeout(timers.current.shrink);
    if (expandedRef.current) return;
    lastActive.current = Date.now();
    setTucked(false);
    if (cfg.clickThrough) api.setClickThrough(false);
    await place({ w: panel.width, h: panel.height });
    setExpanded(true);
  }, [place, panel, cfg.clickThrough]);

  const collapse = useCallback(() => {
    clearTimeout(timers.current.open);
    if (busy.current) return;
    if (popoverRef.current) {
      setPopoverClosing(true);
      invoke("hide_popover").catch(() => {});
      return;
    }
    if (!expandedRef.current) return;
    setExpanded(false);
    lastActive.current = Date.now();
    if (cfg.clickThrough) api.setClickThrough(true);
    clearTimeout(timers.current.shrink);
    timers.current.shrink = window.setTimeout(() => place(collapsed), COLLAPSE_MS);
  }, [place, collapsed, cfg.clickThrough]);

  // Tuck away after a period without interaction; alerts bring it back.
  useEffect(() => {
    if (!cfg.idleHide) { setTucked(false); return; }
    const id = setInterval(() => {
      if (!expandedRef.current && !busy.current && Date.now() - lastActive.current > cfg.idleHide * 1000) setTucked(true);
    }, 1000);
    return () => clearInterval(id);
  }, [cfg.idleHide]);
  useEffect(() => { if (d.alert || d.hud || d.mcpToast) { lastActive.current = Date.now(); setTucked(false); } }, [d.alert, d.hud, d.mcpToast]);
  useEffect(() => {
    if (!cfg.clickThrough || expanded) return;
    api.setClickThrough(!toastOpen);
  }, [cfg.clickThrough, expanded, toastOpen]);

  // Files dragged onto the island: open the shelf while hovering, store on drop.
  const [dropping, setDropping] = useState(false);
  useEffect(() => {
    const un = getCurrentWebviewWindow().onDragDropEvent((e) => {
      const p = e.payload;
      if (p.type === "enter") {
        setDropping(true);
        setPage("shelf"); localStorage.setItem("page", "shelf");
        expand();
      } else if (p.type === "drop") {
        setDropping(false);
        if (p.paths.length) { d.addToShelf(p.paths); d.pushAlert(`已暂存 ${p.paths.length} 个文件`, true); }
      } else if (p.type === "leave") {
        setDropping(false);
      }
    });
    return () => { un.then((f) => f()); };
  }, [expand, d.addToShelf, d.pushAlert]);

  // Global shortcuts (registered by the Rust side).
  useEffect(() => {
    const un = listen<string>("shortcut", ({ payload }) => {
      const open = (p?: PageId) => { if (p) { setPage(p); localStorage.setItem("page", p); } expand(); };
      if (payload === "toggle") (expandedRef.current ? collapse() : open());
      else if (payload === "clipboard") open("clipboard");
      else if (payload === "translate") {
        // Translate whatever is on the clipboard right now.
        api.clips().then((c) => { const t = c.find((x) => x.kind !== "image")?.text; if (t) d.seedTranslate(t); });
        open("translate");
      }
      else if (payload === "todo") open("todo");
      else if (payload === "mcpSearch") {
        open("mcp");
        window.setTimeout(() => window.dispatchEvent(new CustomEvent("notchdeck-mcp-search")), 60);
      }
      else if (payload === "dnd") d.toggleDnd();
      else if (payload === "prev-page") goRef.current(-1);
      else if (payload === "next-page") goRef.current(1);
    });
    return () => { un.then((f) => f()); };
  }, [expand, collapse, d.seedTranslate, d.toggleDnd]);

  useEffect(() => {
    const onOpen = (e: Event) => {
      const p = (e as CustomEvent<PageId>).detail;
      if (p) { setPage(p); localStorage.setItem("page", p); }
      expand();
    };
    window.addEventListener("notchdeck-open-page", onOpen);
    return () => window.removeEventListener("notchdeck-open-page", onOpen);
  }, [expand]);

  useEffect(() => {
    const un = listen<[boolean, number, number]>("island-cursor", ({ payload: [inside] }) => {
      if (busy.current || popoverRef.current) return;
      if (inside) lastActive.current = Date.now();
      if (inside && cfg.clickThrough && !expandedRef.current) return; // game mode: shortcut only
      if (!inside) holdHover.current = false;
      if (inside && holdHover.current) return; // just collapsed via settings: wait until the pointer leaves
      if (inside) {
        clearTimeout(timers.current.close);
        setTucked(false);
        if (!expandedRef.current && !toastOpenRef.current && cfg.expandMode === "hover" && !timers.current.open) {
          timers.current.open = window.setTimeout(() => { timers.current.open = undefined; expand(); }, cfg.hoverDelay);
        }
      } else {
        clearTimeout(timers.current.open);
        timers.current.open = undefined;
        const typing = (document.activeElement instanceof HTMLInputElement || document.activeElement instanceof HTMLTextAreaElement) && document.hasFocus();
        if (expandedRef.current && !typing) {
          clearTimeout(timers.current.close);
          timers.current.close = window.setTimeout(collapse, 220);
        }
      }
    });
    return () => { un.then((f) => f()); };
  }, [cfg.expandMode, cfg.hoverDelay, cfg.clickThrough, expand, collapse]);

  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") { (document.activeElement as HTMLElement)?.blur(); collapse(); }
      if (!expandedRef.current || (document.activeElement instanceof HTMLInputElement || document.activeElement instanceof HTMLTextAreaElement)) return;
      if (e.key === "ArrowRight") go(1);
      if (e.key === "ArrowLeft") go(-1);
    };
    const blur = () => { if (expandedRef.current && !busy.current) timers.current.close = window.setTimeout(collapse, popoverRef.current ? 60 : 400); };
    window.addEventListener("keydown", key);
    window.addEventListener("blur", blur);
    return () => { window.removeEventListener("keydown", key); window.removeEventListener("blur", blur); };
  });

  /* ---------------- pages ---------------- */
  const go = (dir: number) => {
    const i = pages.indexOf(curPage);
    const next = pages[(i + dir + pages.length) % pages.length];
    setPage(next);
    localStorage.setItem("page", next);
  };
  const goRef = useRef(go);
  goRef.current = go;

  // ← / → work while expanded, except when typing in a field.
  const [typing, setTyping] = useState(false);
  useEffect(() => {
    const field = () => setTyping(document.activeElement instanceof HTMLInputElement || document.activeElement instanceof HTMLTextAreaElement || document.activeElement instanceof HTMLSelectElement);
    window.addEventListener("focusin", field);
    window.addEventListener("focusout", () => setTimeout(field));
    return () => { window.removeEventListener("focusin", field); };
  }, []);
  const arrows = expanded && !typing && pages.length > 1;
  useEffect(() => {
    invoke("set_arrow_keys", { on: arrows }).catch(() => {});
  }, [arrows]);
  useEffect(() => () => { invoke("set_arrow_keys", { on: false }).catch(() => {}); }, []);

  // Press and drag sideways on the panel to switch pages.
  const pageRef = useRef<HTMLDivElement>(null);
  const onSwipeStart = (e: React.PointerEvent) => {
    if (e.button !== 0 || pages.length < 2) return;
    const t = e.target as HTMLElement;
    if (t.closest("input, textarea, select, [draggable='true'], .no-swipe")) return;
    const x0 = e.clientX, y0 = e.clientY;
    let dx = 0, swiping = false, cancelled = false;
    const el = pageRef.current;
    const move = (ev: PointerEvent) => {
      dx = ev.clientX - x0;
      const dy = ev.clientY - y0;
      if (!swiping && !cancelled) {
        if (Math.abs(dy) > 10 && Math.abs(dy) > Math.abs(dx)) cancelled = true; // vertical: let lists scroll / select
        else if (Math.abs(dx) > 10) swiping = true;
      }
      if (swiping && el) { el.style.transition = "none"; el.style.transform = `translateX(${dx * 0.6}px)`; el.style.opacity = String(1 - Math.min(0.5, Math.abs(dx) / 400)); }
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      if (el) { el.style.transition = ""; el.style.transform = ""; el.style.opacity = ""; }
      if (!swiping) return;
      // Don't let the drag end as a click on whatever is under the pointer.
      const swallow = (ce: MouseEvent) => { ce.stopPropagation(); ce.preventDefault(); };
      window.addEventListener("click", swallow, { capture: true, once: true });
      setTimeout(() => window.removeEventListener("click", swallow, { capture: true }), 80);
      if (Math.abs(dx) > 60) goRef.current(dx < 0 ? 1 : -1);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  const wheelAcc = useRef(0);
  const onWheel = (e: React.WheelEvent) => {
    if ((e.target as HTMLElement).closest(".scroll")) return;
    wheelAcc.current += Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
    if (Math.abs(wheelAcc.current) > 60) { go(wheelAcc.current > 0 ? 1 : -1); wheelAcc.current = 0; }
  };

  /* ---------------- drag to move ---------------- */
  const onDragStart = (e: React.PointerEvent) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest("button,input,textarea,.no-drag,.handle")) return;
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    clearTimeout(timers.current.open);
    timers.current.open = undefined;
    const sx = e.screenX, sy = e.screenY;
    // Grab point relative to the island's top-centre, in window (logical) px.
    const grabX = e.clientX - window.innerWidth / 2, grabY = e.clientY;
    let moved = false, pending = false;
    let last: { monitor: string; dock: Dock; x: number; y: number } | null = null;
    const move = (ev: PointerEvent) => {
      const dx = ev.screenX - sx, dy = ev.screenY - sy;
      if (!moved && Math.hypot(dx, dy) < 4) return;
      if (cfg.lockPosition || pending) return;
      moved = true;
      busy.current = true;
      pending = true;
      const exp = expandedRef.current;
      const hb = exp ? { w: panel.width, h: panel.height } : horiz;
      const vb = exp ? { w: panel.width, h: panel.height } : vert;
      // The Rust side follows the real cursor, so the island can cross to another
      // display; near a left/right edge it snaps into a vertical capsule.
      api.drag((hb.w + SHOULDER * 2) * s, hb.h * s, vb.w * s, vb.h * s, side ? 0 : grabX, side ? 0 : grabY, cfg.shape === "capsule" ? CAPSULE_GAP : 0)
        .then((r) => { last = r; setPos({ x: r.x, y: r.y, dock: r.dock }); })
        .finally(() => { pending = false; });
    };
    const up = () => {
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      busy.current = false;
      setReplace((n) => n + 1); // apply any size change skipped while dragging
      if (moved && last) {
        const r: { monitor: string; dock: Dock; x: number; y: number } = last;
        setCfg({ ...cfg, position: { x: r.x, y: r.y, dock: r.dock }, monitor: r.monitor });
      } else if (cfg.expandMode === "click" && !expandedRef.current) {
        expand();
      }
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
  };

  /* ---------------- edge resize ---------------- */
  const onResizeStart = (edge: string) => (e: React.PointerEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    busy.current = true;
    const sx = e.screenX, sy = e.screenY, start = { ...panel };
    let raf = 0, cur = start;
    const move = (ev: PointerEvent) => {
      const dx = (ev.screenX - sx) / s, dy = (ev.screenY - sy) / s;
      let w = start.width, h = start.height;
      if (edge.includes("l")) w = start.width - dx * 2;
      if (edge.includes("r")) w = start.width + dx * 2;
      if (edge.includes("b")) h = start.height + dy;
      cur = { width: Math.round(Math.max(420, Math.min(1200, w)) / 2) * 2, height: Math.round(Math.max(180, Math.min(640, h))) };
      if (!raf) raf = requestAnimationFrame(() => {
        raf = 0;
        setPanel(cur);
        if (popoverRef.current) {
          invoke("resize_popover", { width: cur.width * s, height: cur.height * s }).catch(() => {});
        } else {
          place({ w: cur.width, h: cur.height });
        }
      });
    };
    const up = () => {
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      busy.current = false;
      setCfg({ ...cfg, panel: cur });
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
  };

  const Page = PAGES[curPage];
  const meta = PAGE_META[curPage];
  const radius = popover ? 18 : expanded ? 26 : toastOpen ? 20 : floating ? PILL_H / 2 : side ? SIDE_W / 2 : 14;
  const borderRadius = popover
    ? `${radius}px`
    : side
      ? dock === "left" ? `0 ${radius}px ${radius}px 0` : `${radius}px 0 0 ${radius}px`
      : bottom ? `${radius}px ${radius}px 0 0`
      : floating ? `${radius}px` : `0 0 ${radius}px ${radius}px`;

  const openToastTarget = () => {
    const t = d.mcpToast;
    if (!t) return;
    d.dismissMcpToast();
    if (t.url) {
      invoke("open_url", { url: t.url }).catch(() => {});
    } else {
      setPage("mcp");
      localStorage.setItem("page", "mcp");
      expand();
    }
  };

  return (
    <div className="stage" style={s === 1 ? undefined : { zoom: s }}>
      <div
        className={`body ${dropping ? "dropping" : ""} ${popover ? "popover" : ""} ${popoverClosing ? "closing" : ""} ${toastOpen ? "toast-open" : ""} ${!expanded && !toastOpen && mcpRunning ? "mcp-glow-run" : ""} ${!expanded && !toastOpen && mcpWarning ? "mcp-glow-warn" : ""} ${(tucked || lineMode) && !expanded && !toastOpen ? "tucked" : ""} ${lineMode && !toastOpen ? "line-shape" : ""} ${expanded ? "expanded" : "collapsed"} ${floating ? "floating" : "docked"} dock-${dock}`}
        style={{ width: Math.round(body.w / 2) * 2, height: Math.round(body.h), borderRadius, ["--alpha" as string]: `${Math.round(cfg.opacity * 100)}%` }}
        onPointerDown={!expanded && !toastOpen ? onDragStart : undefined}
        onWheel={expanded ? onWheel : undefined}
      >
        {!floating && !side && !popover && <><i className="shoulder l" /><i className="shoulder r" /></>}
        {toastOpen && d.mcpToast ? (
          <div
            className="mcp-toast no-drag"
            key={d.mcpToast.id}
            onClick={openToastTarget}
            onMouseEnter={() => d.holdMcpToast(true)}
            onMouseLeave={() => d.holdMcpToast(false)}
            role="button"
            tabIndex={0}
          >
            <div className="mcp-toast-body">
              <div className="mcp-toast-title" data-notr>{d.mcpToast.title}</div>
              <div className="mcp-toast-msg" data-notr>{d.mcpToast.message}</div>
            </div>
            <div className="mcp-toast-act">
              {d.mcpToast.url && <button className="pill-btn primary" onClick={(e) => { e.stopPropagation(); openToastTarget(); }}>打开</button>}
              <button className="icon-btn mcp-toast-x" title="关闭" onClick={(e) => { e.stopPropagation(); d.dismissMcpToast(); }}>✕</button>
            </div>
            <span className="mcp-toast-bar" />
          </div>
        ) : (
          <Compact ref={compactRef} vertical={side} />
        )}
        <div className="panel">
          <div className="p-head" onPointerDown={onDragStart}>
            <div className="p-title">{meta.title[0]}<em>{meta.title[1]}</em></div>
            <div className="p-clock"><span>{fmtDate(now)}</span><b>{fmtClock(now, cfg.clock24)}</b></div>
            <div className="p-actions" onPointerDown={(e) => e.stopPropagation()}>
              <span id="p-head-slot" className="p-head-slot" />
              {d.updateState.phase === "available" && (
                <button
                  className="pill-btn p-upd-btn"
                  title={`发现新版本 v${d.updateState.version}，点击直接下载并安装`}
                  onClick={(e) => { e.stopPropagation(); d.installUpdate(); }}
                >
                  {`更新 v${d.updateState.version}`}
                </button>
              )}
              {d.updateState.phase === "downloading" && (
                <button className="pill-btn p-upd-btn busy" disabled>
                  {d.updateState.pct != null ? `下载 ${d.updateState.pct}%` : "下载中…"}
                </button>
              )}
              {d.updateState.phase === "ready" && (
                <button
                  className="pill-btn p-upd-btn ready"
                  title={`v${d.updateState.version} 已下载完成，点击立即重启更新`}
                  onClick={(e) => { e.stopPropagation(); d.relaunchApp(); }}
                >
                  重启更新
                </button>
              )}
              {d.updateState.phase === "error" && (
                <button
                  className="pill-btn p-upd-btn err"
                  title={d.updateState.error || "更新失败，点击重试"}
                  onClick={(e) => { e.stopPropagation(); d.installUpdate(); }}
                >
                  重试更新
                </button>
              )}
              {(curPage === "ai" || curPage === "details" || curPage === "weather" || curPage === "calendar") && (
                <button className="icon-btn" title="刷新" onClick={() => (curPage === "calendar" ? d.refreshCalendar() : curPage !== "weather" ? d.refreshUsage() : d.refreshWeather())}><Icon name="refresh" size={15} /></button>
              )}
              <button
                className={`icon-btn ${d.dndActive ? "dnd-on" : ""}`}
                title={d.dndActive ? "勿扰模式已开启（点击恢复提醒）" : "开启勿扰模式（暂停所有提醒）"}
                onClick={(e) => { e.stopPropagation(); d.toggleDnd(); }}
              >
                <Icon name={d.dndActive ? "bellOff" : "bell"} size={15} />
              </button>
              <button className="icon-btn" title="设置" onClick={() => { holdHover.current = true; collapse(); api.openSettings(); }}><Icon name="settings" size={15} /></button>
            </div>
          </div>
          <div className="p-main" onPointerDown={onSwipeStart}>
            {pages.length > 1 && <button className="nav prev" onClick={() => go(-1)} aria-label="上一页"><Icon name="left" size={14} /></button>}
            <div className="p-page" key={curPage} ref={pageRef}><Page /></div>
            {pages.length > 1 && <button className="nav next" onClick={() => go(1)} aria-label="下一页"><Icon name="right" size={14} /></button>}
          </div>
          {expanded && d.mcpToast && (
            <div className="mcp-toast-inline no-drag" onClick={openToastTarget} role="button" tabIndex={0}>
              <span className="mcp-toast-in-t" data-notr>{d.mcpToast.title}</span>
              <span className="mcp-toast-in-m" data-notr>{d.mcpToast.message}</span>
              {d.mcpToast.url && <button className="pill-btn primary" onClick={(e) => { e.stopPropagation(); openToastTarget(); }}>打开</button>}
              <button className="icon-btn mcp-toast-x" onClick={(e) => { e.stopPropagation(); d.dismissMcpToast(); }}>✕</button>
            </div>
          )}
          {pages.length > 1 && (
            <div className="dots">
              {pages.map((p) => <button key={p} className={p === curPage ? "on" : ""} onClick={() => { setPage(p); localStorage.setItem("page", p); }} title={PAGE_META[p].label} />)}
            </div>
          )}
          <i className="handle h-l" onPointerDown={onResizeStart("l")} />
          <i className="handle h-r" onPointerDown={onResizeStart("r")} />
          <i className="handle h-b" onPointerDown={onResizeStart("b")} />
          <i className="handle h-bl" onPointerDown={onResizeStart("lb")} />
          <i className="handle h-br" onPointerDown={onResizeStart("rb")} />
        </div>
      </div>
    </div>
  );
}
