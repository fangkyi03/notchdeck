import { setLang } from "../lib/i18n";
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { api } from "../lib/api";
import { todayKey } from "../lib/format";
import { HAS_MESSAGES, type  CalEvent, type ClipItem, type Device, type AgentTask, type Build, type LoadedPlugin, type McpTask, type McpToast, type StatusEvent, type Column, type Config, type Messages, type ShelfItem, type WaterState, type FocusState, type LyricLine, type Media, type Sys, type Todo, type Weather } from "../lib/types";

const HIST = 60;
export type Hist = { cpu: number[]; mem: number[]; gpu: number[]; rx: number[]; tx: number[] };

type Data = {
  cfg: Config;
  setCfg: (c: Config, persist?: boolean) => void;
  sys: Sys | null;
  hist: Hist;
  cols: Column[];
  refreshUsage: () => Promise<void>;
  media: Media | null;
  /** Interpolated playback position (seconds). */
  position: number;
  lyrics: LyricLine[];
  lyricIndex: number;
  weather: Weather | null;
  weatherError: string;
  refreshWeather: () => void;
  clips: ClipItem[];
  messages: Messages;
  reloadClips: () => void;
  shelf: ShelfItem[];
  setShelf: (s: ShelfItem[]) => void;
  addToShelf: (paths: string[]) => void;
  translateSeed: { text: string; n: number };
  seedTranslate: (text: string) => void;
  events: CalEvent[];
  calErrors: string[];
  refreshCalendar: () => void;
  localEvents: CalEvent[];
  setLocalEvents: (e: CalEvent[]) => void;
  water: WaterState;
  drink: (ml?: number) => void;
  undoDrink: () => void;
  notes: Record<string, string>;
  setNote: (date: string, text: string) => void;
  devices: Device[];
  agents: AgentTask[];
  mcpTasks: McpTask[];
  plugins: LoadedPlugin[];
  builds: Build[];
  setBuilds: (b: Build[]) => void;
  hud: StatusEvent | null;
  todos: Todo[];
  setTodos: (t: Todo[]) => void;
  focus: FocusState;
  setFocus: (f: FocusState) => void;
  now: Date;
  /** Short message shown in the collapsed island (quota alert, timer done…). */
  alert: string | null;
  pushAlert: (msg: string, force?: boolean) => void;
  dndActive: boolean;
  toggleDnd: (enabled?: boolean, until?: number) => void;
  mcpToast: McpToast | null;
  dismissMcpToast: () => void;
  holdMcpToast: (hold: boolean) => void;
  updateState: UpdateState;
  checkUpdate: (force?: boolean) => void;
  installUpdate: () => void;
  relaunchApp: () => void;
};

export type UpdateState = {
  phase: "idle" | "checking" | "available" | "downloading" | "ready" | "error";
  version?: string;
  pct?: number;
  error?: string;
};

const Ctx = createContext<Data>(null as unknown as Data);
export const useData = () => useContext(Ctx);

const DEFAULT_FOCUS: FocusState = { mode: "work", running: false, endsAt: 0, remaining: 0, rounds: 0 };

/** Today's start-of-window time ("09:00") in ms, so the first reminder waits one interval. */
function startOfToday(hm: string): number {
  const [h, m] = hm.split(":").map(Number);
  const d = new Date();
  d.setHours(h || 0, m || 0, 0, 0);
  return d.getTime();
}

export function DataProvider({ initial, children }: { initial: Config; children: ReactNode }) {
  const [cfg, setCfgState] = useState(initial);
  const [sys, setSys] = useState<Sys | null>(null);
  const [hist, setHist] = useState<Hist>({ cpu: [], mem: [], gpu: [], rx: [], tx: [] });
  const [cols, setCols] = useState<Column[]>([]);
  const [media, setMedia] = useState<Media | null>(null);
  const mediaAt = useRef(0);
  const [lyrics, setLyrics] = useState<LyricLine[]>([]);
  const [weather, setWeather] = useState<Weather | null>(null);
  const [weatherError, setWeatherError] = useState("");
  const [clips, setClips] = useState<ClipItem[]>([]);
  const [messages, setMessages] = useState<Messages>({ platform: "", apps: [], toasts: [], toast_status: "" });
  const seenMsg = useRef<Set<string>>(new Set());
  const msgLoaded = useRef(false);
  const [todos, setTodosState] = useState<Todo[]>([]);
  const [shelf, setShelfState] = useState<ShelfItem[]>([]);
  const [remoteEvents, setRemoteEvents] = useState<CalEvent[]>([]);
  const [calErrors, setCalErrors] = useState<string[]>([]);
  const [localEvents, setLocalEventsState] = useState<CalEvent[]>([]);
  const [water, setWaterState] = useState<WaterState>({ date: todayKey(), ml: 0, log: [], lastAt: 0 });
  const [notes, setNotes] = useState<Record<string, string>>({});
  const reminded = useRef<Set<string>>(new Set());
  const [devices, setDevices] = useState<Device[]>([]);
  const [agents, setAgents] = useState<AgentTask[]>([]);
  const [mcpTasks, setMcpTasks] = useState<McpTask[]>([]);
  const [plugins, setPlugins] = useState<LoadedPlugin[]>([]);
  const [builds, setBuilds] = useState<Build[]>([]);
  const [hud, setHud] = useState<StatusEvent | null>(null);
  const hudTimer = useRef<number>();
  const [translateSeed, setTranslateSeed] = useState({ text: "", n: 0 });
  const seedTranslate = useCallback((text: string) => setTranslateSeed((s) => ({ text, n: s.n + 1 })), []);
  const [focus, setFocusState] = useState<FocusState>(DEFAULT_FOCUS);
  const [now, setNow] = useState(new Date());
  const [alert, setAlert] = useState<string | null>(null);
  const alertTimer = useRef<number>();
  const [mcpToast, setMcpToast] = useState<McpToast | null>(null);
  const toastTimer = useRef<number>();
  const alerted = useRef<Record<string, number>>({});

  const dismissMcpToast = useCallback(() => {
    clearTimeout(toastTimer.current);
    setMcpToast(null);
  }, []);

  const holdMcpToast = useCallback((hold: boolean) => {
    clearTimeout(toastTimer.current);
    if (!hold) {
      toastTimer.current = window.setTimeout(() => setMcpToast(null), 5_000);
    }
  }, []);

  const dndActive = Boolean(cfg.dnd) && (!cfg.dndUntil || cfg.dndUntil > Math.floor(now.getTime() / 1000));
  const dndRef = useRef(dndActive);
  dndRef.current = dndActive;

  // Auto-disable timed DND once its expiry passes.
  useEffect(() => {
    if (cfg.dnd && cfg.dndUntil && cfg.dndUntil > 0 && Math.floor(now.getTime() / 1000) >= cfg.dndUntil) {
      api.setDnd(false, 0).catch(() => {});
    }
  }, [cfg.dnd, cfg.dndUntil, now]);

  // Immediately clear any visible alert/toast/HUD when entering DND mode.
  useEffect(() => {
    if (dndActive) {
      clearTimeout(alertTimer.current);
      clearTimeout(toastTimer.current);
      clearTimeout(hudTimer.current);
      setAlert(null);
      setMcpToast(null);
      setHud(null);
    }
  }, [dndActive]);

  const toggleDnd = useCallback((enabled?: boolean, until = 0) => {
    const next = enabled ?? !dndRef.current;
    api.setDnd(next, next ? until : 0).catch(() => {});
  }, []);

  const pushMcpToast = useCallback((t: McpToast) => {
    if (dndRef.current) return;
    setMcpToast(t);
    clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setMcpToast(null), 10_000);
  }, []);

  const pushAlert = useCallback((msg: string, force = false) => {
    if (dndRef.current && !force) return;
    setAlert(msg);
    clearTimeout(alertTimer.current);
    alertTimer.current = window.setTimeout(() => setAlert(null), 5000);
  }, []);

  const setCfg = useCallback((c: Config, persist = true) => {
    setCfgState(c);
    if (persist) api.saveConfig(c);
  }, []);

  useEffect(() => {
    const un = listen<Config>("config-changed", (e) => { setLang(e.payload.lang); setCfgState(e.payload); });
    return () => { un.then((f) => f()); };
  }, []);

  /* ---- system (only when visible and enabled) ---- */
  const needSys = useMemo(() => {
    const sysCompact = cfg.compact.items.some((i) => i === "cores" || i === "cpu" || i === "mem" || i === "gpu" || i === "net");
    const sysPage = cfg.pages.some((p) => p.id === "monitor" && p.enabled);
    return sysCompact || sysPage;
  }, [cfg.compact.items, cfg.pages]);
  useEffect(() => {
    if (!needSys) return;
    const tick = async () => {
      if (document.hidden) return;
      try {
        const s = await api.sys();
        setSys(s);
        setHist((h) => {
          const push = (a: number[], v: number) => [...a.slice(-(HIST - 1)), v];
          return {
            cpu: push(h.cpu, s.cpu),
            mem: push(h.mem, (s.mem_used / Math.max(1, s.mem_total)) * 100),
            gpu: push(h.gpu, s.gpu ?? 0),
            rx: push(h.rx, s.net_rx),
            tx: push(h.tx, s.net_tx),
          };
        });
      } catch (e) { console.error(e); }
    };
    tick();
    const id = setInterval(tick, 2000);
    return () => clearInterval(id);
  }, [needSys]);

  /* ---- AI usage ---- */
  const refreshUsage = useCallback(async (force = false) => {
    try {
      const c = await api.usage(force);
      setCols(c);
    } catch (e) { console.error(e); }
  }, []);
  useEffect(() => {
    refreshUsage();
    const id = setInterval(() => refreshUsage(), 60_000);
    const un = listen("usage-changed", () => refreshUsage(true));
    return () => { clearInterval(id); un.then((f) => f()); };
  }, [refreshUsage, cfg.providers]);

  // Quota alerts when a reading crosses 70% / 90%.
  useEffect(() => {
    if (!cfg.compact.alerts) return;
    for (const c of cols) for (const q of c.quotas) {
      if (q.percent == null) continue;
      const key = `${c.id}:${q.title}`;
      const level = q.percent >= 90 ? 90 : q.percent >= 70 ? 70 : 0;
      const prev = alerted.current[key] ?? 0;
      if (level > prev) pushAlert(`${c.name} ${q.title}已用 ${Math.round(q.percent)}%`);
      alerted.current[key] = level;
    }
  }, [cols, cfg.compact.alerts, pushAlert]);

  /* ---- media + lyrics (only when visible and enabled) ---- */
  const needMedia = useMemo(() => {
    const mediaCompact = cfg.compact.items.some((i) => i === "music" || i === "lyric" || i === "eq");
    const mediaPage = cfg.pages.some((p) => p.id === "music" && p.enabled);
    return mediaCompact || mediaPage;
  }, [cfg.compact.items, cfg.pages]);
  useEffect(() => {
    if (!needMedia) return;
    const tick = async () => {
      if (document.hidden) return;
      try {
        const m = await api.media();
        mediaAt.current = performance.now();
        setMedia(m);
      } catch (e) { console.error(e); }
    };
    tick();
    const id = setInterval(tick, 3000);
    return () => clearInterval(id);
  }, [needMedia]);
  const trackKey = media ? `${media.title}|${media.artist}` : "";
  useEffect(() => {
    setLyrics([]);
    if (!media || !media.title) return;
    let alive = true;
    api.lyrics(media).then((l) => alive && setLyrics(l)).catch(() => {});
    return () => { alive = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [trackKey]);

  /* ---- adaptive clock (avoids 4Hz full-tree React re-renders when idle) ---- */
  const clockMs = media?.playing && lyrics.length > 0 ? 500 : (focus.running || media?.playing) ? 1000 : 4000;
  useEffect(() => {
    const id = setInterval(() => {
      if (!document.hidden) setNow(new Date());
    }, clockMs);
    const onVis = () => { if (!document.hidden) setNow(new Date()); };
    document.addEventListener("visibilitychange", onVis);
    return () => { clearInterval(id); document.removeEventListener("visibilitychange", onVis); };
  }, [clockMs]);
  const position = media ? Math.min(media.duration || Infinity, media.position + (media.playing ? (performance.now() - mediaAt.current) / 1000 : 0)) : 0;
  const lyricIndex = useMemo(() => {
    let i = -1;
    for (let k = 0; k < lyrics.length; k++) { if (lyrics[k].t <= position + 0.3) i = k; else break; }
    return i;
  }, [lyrics, position]);

  /* ---- weather ---- */
  const refreshWeather = useCallback((force = false) => {
    api.weather(force).then((w) => { setWeather(w); setWeatherError(""); }).catch((e) => setWeatherError(String(e)));
  }, []);
  useEffect(() => {
    if (!cfg.pages.find((p) => p.id === "weather")?.enabled && !cfg.compact.items.includes("weather")) return;
    api.storeGet<Weather>("weather-cache").then((w) => w && setWeather((cur) => cur ?? w));
    refreshWeather();
    const id = setInterval(() => refreshWeather(), 15 * 60_000);
    return () => clearInterval(id);
  }, [cfg.weatherCity, refreshWeather, cfg.pages, cfg.compact.items]);

  /* ---- messages ---- */
  useEffect(() => {
    if (!HAS_MESSAGES) return;
    api.messages().then((m) => { msgLoaded.current = true; setMessages(m); });
    const un = listen<Messages>("messages-changed", (e) => setMessages(e.payload));
    return () => { un.then((f) => f()); };
  }, []);
  useEffect(() => {
    // Announce apps that just started showing unread / flashing, and new toasts.
    const keys = new Set([...messages.apps.map((a) => `a:${a.id}:${a.since}`), ...messages.toasts.map((t) => `t:${t.id}`)]);
    const fresh = [...keys].filter((k) => !seenMsg.current.has(k));
    // Unread that already existed at startup is not "new".
    if (msgLoaded.current && seenMsg.current.size && fresh.length) {
      const k = fresh[0];
      if (k.startsWith("a:")) {
        const a = messages.apps.find((x) => k.startsWith(`a:${x.id}:`));
        if (a) pushAlert(`${a.name} 有新消息${a.count ? `（${a.count}）` : ""}`);
      } else {
        const t = messages.toasts.find((x) => k === `t:${x.id}`);
        if (t) pushAlert(`${t.app}：${t.title || t.body}`);
      }
    }
    if (msgLoaded.current) seenMsg.current = keys.size ? keys : new Set(["∅"]);
  }, [messages, pushAlert]);

  /* ---- clipboard ---- */
  useEffect(() => {
    api.clips().then(setClips);
    const un = listen("clipboard-changed", () => api.clips().then(setClips));
    return () => { un.then((f) => f()); };
  }, []);
  const reloadClips = useCallback(() => { api.clips().then(setClips); }, []);

  /* ---- todos & focus (persisted) ---- */
  useEffect(() => {
    api.storeGet<Todo[]>("todos").then((t) => t && setTodosState(t));
    api.storeGet<ShelfItem[]>("shelf").then((s) => s && setShelfState(s));
    api.storeGet<CalEvent[]>("events").then((e) => e && setLocalEventsState(e));
    api.storeGet<WaterState>("water").then((w) => w && setWaterState(w));
    api.storeGet<Record<string, string>>("notes").then((n) => n && setNotes(n));
    api.storeGet<FocusState>("focus").then((f) => f && setFocusState(f));
  }, []);
  /* ---- calendar ---- */
  const refreshCalendar = useCallback((force = false) => {
    if (!cfg.calendars.length) { setRemoteEvents([]); setCalErrors([]); return; }
    invoke<{ events: CalEvent[]; errors: string[] }>("calendar_events", { force })
      .then((r) => { setRemoteEvents(r.events); setCalErrors(r.errors); })
      .catch((e) => setCalErrors([String(e)]));
  }, [cfg.calendars]);
  useEffect(() => {
    refreshCalendar();
    const id = setInterval(() => refreshCalendar(), 10 * 60_000);
    return () => clearInterval(id);
  }, [refreshCalendar]);
  useEffect(() => {
    const un = listen("local-events-changed", () => api.storeGet<CalEvent[]>("events").then((e) => e && setLocalEventsState(e)));
    return () => { un.then((f) => f()); };
  }, []);
  const setLocalEvents = useCallback((e: CalEvent[]) => { setLocalEventsState(e); api.storeSet("events", e); }, []);
  const events = useMemo(() => [...remoteEvents, ...localEvents].sort((a, b) => a.start - b.start), [remoteEvents, localEvents]);
  // Meeting reminders.
  useEffect(() => {
    if (!cfg.eventReminder) return;
    const t = now.getTime() / 1000;
    for (const e of events) {
      if (e.all_day || reminded.current.has(e.id)) continue;
      const left = e.start - t;
      if (left > 0 && left <= cfg.eventReminder * 60) {
        reminded.current.add(e.id);
        pushAlert(`${Math.max(1, Math.round(left / 60))} 分钟后：${e.title}`);
      }
    }
  }, [now, events, cfg.eventReminder, pushAlert]);

  /* ---- water ---- */
  const drink = useCallback((ml?: number) => {
    setWaterState((w) => {
      const base = w.date === todayKey() ? w : { date: todayKey(), ml: 0, log: [], lastAt: 0 };
      const amount = ml ?? cfg.water.cup;
      const next = { ...base, ml: base.ml + amount, log: [...base.log, amount], lastAt: Date.now() };
      api.storeSet("water", next);
      return next;
    });
  }, [cfg.water.cup]);
  const undoDrink = useCallback(() => {
    setWaterState((w) => {
      if (!w.log.length) return w;
      const next = { ...w, ml: Math.max(0, w.ml - w.log[w.log.length - 1]), log: w.log.slice(0, -1) };
      api.storeSet("water", next);
      return next;
    });
  }, []);
  const waterToday = water.date === todayKey() ? water : { date: todayKey(), ml: 0, log: [], lastAt: water.lastAt };
  const lastWaterNag = useRef(0);
  useEffect(() => {
    const w = cfg.water;
    if (!w.enabled || waterToday.ml >= w.goal) return;
    const hm = `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}`;
    if (hm < w.start || hm > w.end) return;
    const since = Math.max(waterToday.lastAt, lastWaterNag.current, startOfToday(w.start));
    if (Date.now() - since >= w.interval * 60_000) {
      lastWaterNag.current = Date.now();
      pushAlert(`该喝水了 💧 今天 ${waterToday.ml}/${w.goal} ml`);
    }
  }, [now, cfg.water, waterToday.ml, waterToday.lastAt, pushAlert]);

  /* ---- update check (on startup, on panel open with 3-min throttle, and daily) ---- */
  const [updateState, setUpdateState] = useState<UpdateState>({ phase: "idle" });
  const updRef = useRef<import("@tauri-apps/plugin-updater").Update | null>(null);
  const lastCheckAt = useRef(0);
  const checkingRef = useRef(false);

  const checkUpdate = useCallback((force = false) => {
    if (checkingRef.current) return;
    if (!force && (updateState.phase === "downloading" || updateState.phase === "ready")) return;
    const nowMs = Date.now();
    if (!force && nowMs - lastCheckAt.current < 180_000) return;
    checkingRef.current = true;
    lastCheckAt.current = nowMs;
    if (force) setUpdateState((s) => (s.phase === "available" ? s : { phase: "checking" }));
    import("@tauri-apps/plugin-updater")
      .then(({ check }) => check())
      .then((u) => {
        updRef.current = u;
        if (u) {
          setUpdateState({ phase: "available", version: u.version });
        } else {
          setUpdateState({ phase: "idle" });
        }
      })
      .catch((e) => {
        // Allow retry after 30s if transient network/CI-upload error occurred
        lastCheckAt.current = Date.now() - 150_000;
        if (force) setUpdateState({ phase: "error", error: String(e) });
      })
      .finally(() => {
        checkingRef.current = false;
      });
  }, [updateState.phase]);

  const installUpdate = useCallback(async () => {
    const u = updRef.current;
    if (!u) {
      checkUpdate(true);
      return;
    }
    let total = 0, got = 0;
    setUpdateState({ phase: "downloading", version: u.version, pct: 0 });
    try {
      await u.downloadAndInstall((ev) => {
        if (ev.event === "Started") total = ev.data.contentLength ?? 0;
        if (ev.event === "Progress") {
          got += ev.data.chunkLength;
          setUpdateState({ phase: "downloading", version: u.version, pct: total ? Math.round((got / total) * 100) : undefined });
        }
        if (ev.event === "Finished") setUpdateState({ phase: "ready", version: u.version });
      });
      setUpdateState({ phase: "ready", version: u.version });
    } catch (e) {
      setUpdateState({ phase: "error", version: u.version, error: String(e) });
    }
  }, [checkUpdate]);

  const relaunchApp = useCallback(() => {
    import("@tauri-apps/plugin-process").then(({ relaunch }) => relaunch()).catch(() => {});
  }, []);

  useEffect(() => {
    const first = setTimeout(() => checkUpdate(false), 3_000);
    const id = setInterval(() => checkUpdate(false), 15 * 60_000);
    const un = listen("update-available", () => checkUpdate(true));
    return () => { clearTimeout(first); clearInterval(id); un.then((f) => f()); };
  }, [checkUpdate]);

  /* ---- devices & system status ---- */
  useEffect(() => {
    invoke<Device[]>("get_devices").then(setDevices);
    const a = listen<Device[]>("devices-changed", (e) => setDevices(e.payload));
    const b = listen<StatusEvent>("status", (e) => {
      if (dndRef.current) return;
      setHud(e.payload);
      clearTimeout(hudTimer.current);
      hudTimer.current = window.setTimeout(() => setHud(null), e.payload.kind === "volume" ? 1600 : 2500);
    });
    return () => { a.then((f) => f()); b.then((f) => f()); };
  }, []);

  /* ---- agent tasks & Jenkins ---- */
  const prevAgents = useRef<Map<string, string> | null>(null);
  const prevBuilds = useRef<Map<string, string> | null>(null);
  useEffect(() => {
    invoke<AgentTask[]>("get_agents").then(setAgents);
    invoke<Build[]>("get_builds").then(setBuilds);
    api.mcpTasks().then((t) => t && setMcpTasks(t)).catch(() => {});
    api.listPlugins().then((p) => p && setPlugins(p)).catch(() => {});
    const a = listen<AgentTask[]>("agents-changed", (e) => setAgents(e.payload));
    const b = listen<Build[]>("builds-changed", (e) => setBuilds(e.payload));
    const m = listen<McpTask[]>("mcp-tasks-changed", (e) => setMcpTasks(e.payload));
    const pl = listen<LoadedPlugin[]>("plugins-changed", (e) => setPlugins(e.payload));
    const al = listen<string>("mcp-alert", (e) => pushAlert(e.payload));
    const mt = listen<McpToast>("mcp-toast", (e) => pushMcpToast(e.payload));
    return () => { a.then((f) => f()); b.then((f) => f()); m.then((f) => f()); pl.then((f) => f()); al.then((f) => f()); mt.then((f) => f()); };
  }, [pushAlert, pushMcpToast]);
  useEffect(() => {
    const prev = prevAgents.current;
    prevAgents.current = new Map(agents.map((t) => [t.id, t.state]));
    if (!prev || !cfg.taskAlerts) return;
    for (const t of agents) if (t.state === "done" && prev.get(t.id) === "running") pushAlert(`${t.tool === "claude" ? "Claude" : "Codex"} 完成：${t.title}`);
  }, [agents, cfg.taskAlerts, pushAlert]);
  useEffect(() => {
    const prev = prevBuilds.current;
    prevBuilds.current = new Map(builds.map((b) => [b.job, `${b.number}:${b.state}`]));
    if (!prev || !cfg.taskAlerts) return;
    for (const b of builds) {
      const p = prev.get(b.job);
      if (b.state === "building" || b.state === "error" || p === `${b.number}:${b.state}`) continue;
      if (p && (p.endsWith(":building") || !p.startsWith(`${b.number}:`))) pushAlert(`${b.state === "success" ? "✅" : "❌"} ${b.name} ${b.state === "success" ? "构建成功" : "构建失败"}`);
    }
  }, [builds, cfg.taskAlerts, pushAlert]);

  /* ---- daily notes ---- */
  const setNote = useCallback((date: string, text: string) => {
    setNotes((n) => { const next = { ...n, [date]: text }; if (!text) delete next[date]; api.storeSet("notes", next); return next; });
  }, []);

  const setShelf = useCallback((s: ShelfItem[]) => { setShelfState(s); api.storeSet("shelf", s); }, []);
  const addToShelf = useCallback((paths: string[]) => {
    setShelfState((cur) => {
      const now = Date.now() / 1000;
      const next = [...paths.filter((p) => !cur.some((c) => c.path === p)).map((path) => ({ path, added: now })), ...cur];
      api.storeSet("shelf", next);
      return next;
    });
  }, []);
  const setTodos = useCallback((t: Todo[]) => { setTodosState(t); api.storeSet("todos", t); }, []);
  const setFocus = useCallback((f: FocusState) => { setFocusState(f); api.storeSet("focus", f); }, []);

  useEffect(() => {
    if (!focus.running || Date.now() < focus.endsAt) return;
    const nextMode = focus.mode === "work" ? "rest" : "work";
    pushAlert(focus.mode === "work" ? "专注完成，休息一下吧 ☕" : "休息结束，继续专注 🍅");
    setFocus({ mode: nextMode, running: false, endsAt: 0, remaining: (nextMode === "work" ? cfg.focus.work : cfg.focus.rest) * 60, rounds: focus.rounds + (focus.mode === "work" ? 1 : 0) });
  }, [now, focus, cfg.focus, pushAlert, setFocus]);

  // Carry unfinished todos forward to today.
  useEffect(() => {
    const t = todayKey();
    if (todos.some((x) => !x.done && x.date < t)) setTodos(todos.map((x) => (!x.done && x.date < t ? { ...x, date: t } : x)));
  }, [todos, setTodos]);

  const value: Data = {
    cfg, setCfg, sys, hist, cols, refreshUsage: () => refreshUsage(true), media, position, lyrics, lyricIndex,
    weather, weatherError, refreshWeather: () => refreshWeather(true), clips, messages, reloadClips, shelf, setShelf, addToShelf, translateSeed, seedTranslate, events, calErrors, refreshCalendar: () => refreshCalendar(true), localEvents, setLocalEvents, water: waterToday, drink, undoDrink, notes, setNote, devices, agents, mcpTasks, plugins, builds, setBuilds, hud, todos, setTodos, focus, setFocus, now, alert, pushAlert, dndActive, toggleDnd, mcpToast, dismissMcpToast, holdMcpToast, updateState, checkUpdate, installUpdate, relaunchApp,
  };
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

