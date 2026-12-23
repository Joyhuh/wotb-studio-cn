import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import "./App.css";
import Sidebar from "./components/Sidebar";
import FileTree from "./components/FileTree";
import Editor from "./components/Editor";
import StatusBar from "./components/StatusBar";
import GraphicsView from "./components/GraphicsView";
import ShaderCacheView from "./components/ShaderCacheView";
import PlaygroundView from "./components/PlaygroundView";
import SettingsView from "./components/SettingsView";
import TextureView from "./components/TextureView";
import VoiceView from "./components/VoiceView";
import VoiceCraftView from "./components/VoiceCraftView";
import HelpView from "./components/HelpView";
import { ErrorBoundary } from "./components/ErrorBoundary";
import UnpackView from "./components/UnpackView";
import TtsView from "./components/TtsView";
import type { MaterialSummary, ShaderFileInfo } from "./components/Editor";
import { scanLocalSymbolOccurrences } from "./components/CodeEditor";
import { DEFAULT_LAYOUT, hasUnsavedWork, initialWorkspace, workspaceReducer, type OpenTab, type PanelLayout, type PendingNavigation, type SymbolMap, type SymbolOccurrence } from "./workspace";
import { activityForView, DISABLED_PRESENCE_STATUS, readPresencePreference, writePresencePreference, type PresenceStatus } from "./presence";

export interface VfsEntry { path: string; is_dvpl: boolean; size: number; }
export interface GameInstall { edition: string; path: string; version: string | null; }
export type ActiveView = "files" | "graphics" | "playground" | "cache" | "settings" | "textures" | "voice" | "voicecraft" | "tts" | "unpack" | "help";
type Diagnostic = { severity: string; message: string; line: number; column: number };
type ShaderIndex = { files: ShaderFileInfo[]; macros: string[]; cycles: string[][] };

const LAYOUT_KEY = "dava-resource-studio.layout.v1";
const TREE_KEY = "dava-resource-studio.expanded.v1";
const LAST_GAME_KEY = "dava-resource-studio.lastgame.v1";
const TUTORIAL_KEY = "dava-resource-studio.tutorial.v1";
const normalizePath = (path: string) => path.replace(/\\/g, "/");

function clampLayout(layout: PanelLayout): PanelLayout {
  const viewport = typeof window === "undefined" ? 1400 : window.innerWidth;
  const navCollapsed = typeof layout.navCollapsed === "boolean" ? layout.navCollapsed : DEFAULT_LAYOUT.navCollapsed;
  const navWidth = Number.isFinite(layout.navWidth)
    ? Math.min(320, Math.max(160, layout.navWidth))
    : DEFAULT_LAYOUT.navWidth;
  const availableTree = Math.max(240, viewport - (navCollapsed ? 56 : navWidth) - 360 - 8);
  const treeWidth = Number.isFinite(layout.treeWidth)
    ? Math.min(availableTree, Math.max(240, layout.treeWidth))
    : Math.min(DEFAULT_LAYOUT.treeWidth, availableTree);
  return { navWidth, treeWidth, navCollapsed };
}

function readLayout(): PanelLayout {
  try { return clampLayout({ ...DEFAULT_LAYOUT, ...JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "{}") }); }
  catch { return DEFAULT_LAYOUT; }
}

function readExpanded(): Set<string> {
  try { return new Set(JSON.parse(localStorage.getItem(TREE_KEY) ?? '[""]')); }
  catch { return new Set([""]); }
}

function App() {
  const [workspace, dispatch] = useReducer(workspaceReducer, undefined, () => initialWorkspace(readLayout()));
  const [activeView, setActiveView] = useState<ActiveView>("files");
  const [firstRun] = useState(() => !localStorage.getItem(TUTORIAL_KEY));
  const [gameInstall, setGameInstall] = useState<GameInstall | null>(null);
  const [entries, setEntries] = useState<VfsEntry[]>([]);
  const [expanded, setExpanded] = useState(readExpanded);
  const [status, setStatus] = useState("正在检测游戏…");
  const [diagnostics, setDiagnostics] = useState<Diagnostic[]>([]);
  const [materialSummary, setMaterialSummary] = useState<MaterialSummary | null>(null);
  const [shaderIndex, setShaderIndex] = useState<ShaderIndex>({ files: [], macros: [], cycles: [] });
  const [gameRunning, setGameRunning] = useState(false);
  const [presenceEnabled, setPresenceEnabled] = useState(readPresencePreference);
  const [presenceStatus, setPresenceStatus] = useState<PresenceStatus>(DISABLED_PRESENCE_STATUS);
  const [presenceBusy, setPresenceBusy] = useState(false);
  const [dropActive, setDropActive] = useState(false);
  const [applying, setApplying] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const dialogRef = useRef<HTMLElement>(null);
  const cancelDialogRef = useRef<HTMLButtonElement>(null);
  const applyingRef = useRef(false);
  const requestId = useRef(0);
  const symbolRequestId = useRef(0);
  const revealRequestId = useRef(0);
  const workspaceRef = useRef(workspace);
  workspaceRef.current = workspace;
  const activeTab = useMemo(() => workspace.tabs.find((tab) => tab.path === workspace.activePath) ?? null, [workspace.activePath, workspace.tabs]);
  const activeShader = useMemo(() => shaderIndex.files.find((file) => file.path === activeTab?.path) ?? null, [activeTab?.path, shaderIndex.files]);
  const navigableSymbols = useMemo(() => new Set(shaderIndex.files.flatMap((file) => [...file.defines, ...file.conditions, ...file.properties, ...file.uniforms, ...file.entry_points])), [shaderIndex.files]);
  const presenceActivity = useMemo(() => activityForView(activeView, activeTab?.path ?? null, activeTab?.status), [activeTab?.path, activeTab?.status, activeView]);

  useEffect(() => { localStorage.setItem(LAYOUT_KEY, JSON.stringify(workspace.layout)); }, [workspace.layout]);
  useEffect(() => { localStorage.setItem(TREE_KEY, JSON.stringify([...expanded])); }, [expanded]);
  useEffect(() => {
    const onResize = () => {
      const next = clampLayout(workspaceRef.current.layout);
      if (next.navWidth !== workspaceRef.current.layout.navWidth || next.treeWidth !== workspaceRef.current.layout.treeWidth) {
        dispatch({ type: "SET_LAYOUT", layout: next });
      }
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  // Files dragged onto the window are routed to the active tool（贴图 / 语音 / 拆解）。
  useEffect(() => {
    let dispose: (() => void) | null = null;
    let cancelled = false;
    void getCurrentWebview()
      .onDragDropEvent((event) => {
        const payload = event.payload;
        if (payload.type === "enter" || payload.type === "over") {
          setDropActive(true);
          return;
        }
        if (payload.type === "leave") {
          setDropActive(false);
          return;
        }
        setDropActive(false);
        if (payload.paths.length > 0) {
          window.dispatchEvent(new CustomEvent("dava:file-drop", { detail: payload.paths }));
        }
      })
      .then((unlisten) => {
        if (cancelled) unlisten();
        else dispose = unlisten;
      })
      .catch(() => {
        // Dragging is unavailable outside the desktop shell; ignore silently.
      });
    return () => {
      cancelled = true;
      dispose?.();
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    void invoke<PresenceStatus>("presence_set_enabled", { enabled: presenceEnabled })
      .then((next) => { if (!cancelled) setPresenceStatus(next); })
      .catch(() => {
        if (!cancelled) setPresenceStatus({ enabled: presenceEnabled, state: presenceEnabled ? "disconnected" : "disabled", message: presenceEnabled ? "Discord 状态服务不可用。" : null });
      });
    return () => { cancelled = true; };
  }, []);

  useEffect(() => {
    if (!presenceEnabled) return;
    void invoke("presence_set_activity", { activity: presenceActivity }).catch(() => {
      setPresenceStatus({ enabled: true, state: "disconnected", message: "Discord 状态服务不可用。" });
    });
  }, [presenceActivity, presenceEnabled]);

  useEffect(() => {
    if (!presenceEnabled) { setPresenceStatus(DISABLED_PRESENCE_STATUS); return; }
    const refresh = () => void invoke<PresenceStatus>("presence_status")
      .then(setPresenceStatus)
      .catch(() => setPresenceStatus({ enabled: true, state: "disconnected", message: "Discord 状态服务不可用。" }));
    refresh();
    const timer = window.setInterval(refresh, 5000);
    return () => window.clearInterval(timer);
  }, [presenceEnabled]);

  const changePresence = useCallback(async (enabled: boolean) => {
    setPresenceBusy(true);
    try {
      const next = await invoke<PresenceStatus>("presence_set_enabled", { enabled });
      setPresenceEnabled(enabled);
      writePresencePreference(enabled);
      setPresenceStatus(next);
    } catch {
      setPresenceStatus({ enabled: presenceEnabled, state: presenceEnabled ? "disconnected" : "disabled", message: "无法切换 Discord 状态。" });
    } finally {
      setPresenceBusy(false);
    }
  }, [presenceEnabled]);

  const refreshStaged = useCallback(async () => {
    const paths = await invoke<string[]>("vfs_dirty_paths");
    dispatch({ type: "SET_STAGED_PATHS", paths });
  }, []);

  const performOpenGame = useCallback(async (dir: string, install?: GameInstall) => {    try {
      let resolved = install;
      if (!resolved) {
        resolved = await invoke<GameInstall | null>("game_probe", { path: dir }) ?? undefined;
        if (!resolved) { setStatus(`不是有效的游戏目录：${dir}`); return; }
      }
      await invoke("vfs_open", { root: dir, force: false });
      const list = await invoke<VfsEntry[]>("vfs_list");
      setEntries(list.map((entry) => ({ ...entry, path: normalizePath(entry.path) })));
      setGameInstall(resolved);
      localStorage.setItem(LAST_GAME_KEY, dir);
      try { setShaderIndex(await invoke<ShaderIndex>("shader_index")); } catch { setShaderIndex({ files: [], macros: [], cycles: [] }); }
      dispatch({ type: "CLOSE_ALL" });
      setStatus(`已打开 ${dir}`);
    } catch (error) { setStatus(`无法打开游戏：${error}`); }
  }, []);

  const requestNavigation = useCallback((pending: Exclude<PendingNavigation, null>) => {
    if (applyingRef.current) return;
    if (hasUnsavedWork(workspaceRef.current)) dispatch({ type: "SET_PENDING_NAVIGATION", pending });
    else if (pending.kind === "open-game") void performOpenGame(pending.path, pending.install);
    else if (pending.kind === "exit") void getCurrentWindow().destroy();
  }, [performOpenGame]);

  const refreshProcess = useCallback(async () => {
    try { setGameRunning((await invoke<{ running: boolean }>("game_process_status")).running); } catch { setGameRunning(false); }
  }, []);
  useEffect(() => { void refreshProcess(); const timer = window.setInterval(() => { if (!document.hidden) void refreshProcess(); }, 5000); return () => window.clearInterval(timer); }, [refreshProcess]);

  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(() => {
      if (!activeTab || !["clean", "draft", "staged"].includes(activeTab.status)) { setDiagnostics([]); setMaterialSummary(null); return; }
      const extension = activeTab.path.split(".").pop()?.toLowerCase();
      const kind = extension === "material" ? "material" : extension === "json" ? "json" : extension === "yaml" || extension === "yml" ? "yaml" : "plain";
      void invoke<Diagnostic[]>("resource_validate", { kind, text: activeTab.draft }).then((items) => { if (!cancelled) setDiagnostics(items); });
      if (kind === "material") void invoke<MaterialSummary>("material_inspect", { text: activeTab.draft }).then((summary) => { if (!cancelled) setMaterialSummary(summary); }).catch(() => { if (!cancelled) setMaterialSummary(null); });
      else setMaterialSummary(null);
    }, 250);
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [activeTab]);

  useEffect(() => {
    void (async () => {
      const last = localStorage.getItem(LAST_GAME_KEY);
      try {
        const installs = await invoke<GameInstall[]>("game_detect");
        // 优先恢复上次打开的游戏目录（用检测结果里的元数据，保证 edition 准确）。
        const restored = last ? installs.find((item) => item.path === last) : undefined;
        if (restored) { await performOpenGame(restored.path, restored); return; }
        if (last) {
          const probed = await invoke<GameInstall | null>("game_probe", { path: last }).catch(() => null);
          if (probed) { await performOpenGame(last, probed); return; }
        }
        if (installs[0]) await performOpenGame(installs[0].path, installs[0]);
        else setStatus("未检测到游戏，请手动打开文件夹。");
      } catch (error) { setStatus(`游戏检测失败：${error}`); }
    })();
  }, [performOpenGame]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void getCurrentWindow().onCloseRequested((event) => {
      if (hasUnsavedWork(workspaceRef.current)) {
        event.preventDefault();
        dispatch({ type: "SET_PENDING_NAVIGATION", pending: { kind: "exit" } });
      }
    }).then((fn) => { unlisten = fn; });
    return () => unlisten?.();
  }, []);

  const finishTutorial = useCallback(() => {
    localStorage.setItem(TUTORIAL_KEY, "1");
    setActiveView("files");
  }, []);

  // 首次启动时自动打开使用指南。
  useEffect(() => {
    if (firstRun) setActiveView("help");
  }, [firstRun]);

  const browse = useCallback(async () => {
    const dir = await open({ directory: true, multiple: false });
    if (typeof dir === "string") requestNavigation({ kind: "open-game", path: dir });
  }, [requestNavigation]);

  const selectFile = useCallback(async (rawPath: string) => {
    if (applyingRef.current) return;
    const path = normalizePath(rawPath);
    const existing = workspaceRef.current.tabs.find((tab) => tab.path === path);
    if (existing) { dispatch({ type: "ACTIVATE_TAB", path }); return; }
    const id = ++requestId.current;
    dispatch({ type: "OPEN_TAB", path, requestId: id });
    try {
      const bytes = await invoke<ArrayBuffer>("vfs_read", { vpath: path });
      try {
        const content = new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(bytes));
        dispatch({ type: "LOAD_TEXT", path, requestId: id, content });
      } catch {
        dispatch({ type: "LOAD_BINARY", path, requestId: id, size: bytes.byteLength });
      }
    } catch (error) { dispatch({ type: "LOAD_ERROR", path, requestId: id, error: String(error) }); }
  }, []);

  const requestSymbolMap = useCallback(async (symbol: string, pinned: boolean) => {
    const path = workspaceRef.current.activePath;
    if (!path || !/\.(sl|slh)$/i.test(path)) return;
    const id = ++symbolRequestId.current;
    dispatch({ type: "START_SYMBOL_MAP", symbol, requestId: id, pinned });
    try {
      const map = await invoke<SymbolMap>("shader_symbol_map", { path, symbol });
      const tab = workspaceRef.current.tabs.find((item) => item.path === path);
      if (tab && ["clean", "draft", "staged"].includes(tab.status)) {
        const local = scanLocalSymbolOccurrences(path, tab.draft, symbol);
        map.occurrences = [...local, ...map.occurrences.filter((item) => item.path !== path)];
      }
      dispatch({ type: "SET_SYMBOL_MAP", map, requestId: id });
    } catch (error) {
      dispatch({ type: "SET_SYMBOL_MAP_ERROR", error: String(error), requestId: id });
    }
  }, []);

  const previewSymbol = useCallback((symbol: string | null) => {
    if (workspaceRef.current.symbolNavigation.pinned) return;
    if (!symbol || !navigableSymbols.has(symbol)) { dispatch({ type: "CLEAR_SYMBOL_MAP" }); return; }
    if (workspaceRef.current.symbolNavigation.symbol === symbol && workspaceRef.current.symbolNavigation.map) return;
    void requestSymbolMap(symbol, false);
  }, [navigableSymbols, requestSymbolMap]);

  const pinSymbol = useCallback((symbol: string) => { void requestSymbolMap(symbol, true); }, [requestSymbolMap]);

  const navigateOccurrence = useCallback(async (occurrence: SymbolOccurrence) => {
    const occurrences = workspaceRef.current.symbolNavigation.map?.occurrences ?? [];
    const index = occurrences.findIndex((item) => item.path === occurrence.path && item.line === occurrence.line && item.column === occurrence.column && item.kind === occurrence.kind);
    if (index >= 0) dispatch({ type: "SET_SYMBOL_INDEX", index });
    await selectFile(occurrence.path);
    dispatch({ type: "SET_REVEAL_TARGET", target: { ...occurrence, requestId: ++revealRequestId.current } });
  }, [selectFile]);

  const navigateByOffset = useCallback((offset: number) => {
    const navigation = workspaceRef.current.symbolNavigation;
    const occurrences = navigation.map?.occurrences ?? [];
    if (!occurrences.length) return;
    const index = (Math.max(navigation.currentIndex, 0) + offset + occurrences.length) % occurrences.length;
    void navigateOccurrence(occurrences[index]);
  }, [navigateOccurrence]);

  const goToDefinition = useCallback(() => {
    const occurrence = workspaceRef.current.symbolNavigation.map?.occurrences.find((item) => item.kind.endsWith("_declaration") || item.kind === "macro_definition");
    if (occurrence) void navigateOccurrence(occurrence);
  }, [navigateOccurrence]);

  useEffect(() => {
    const navigation = workspaceRef.current.symbolNavigation;
    if (navigation.pinned && navigation.symbol && activeTab && /\.(sl|slh)$/i.test(activeTab.path)) {
      const remainsInsideMappedScope = navigation.map?.occurrences.some((item) => item.path === activeTab.path);
      if (!remainsInsideMappedScope) void requestSymbolMap(navigation.symbol, true);
    }
    else if (!navigation.pinned) dispatch({ type: "CLEAR_SYMBOL_MAP" });
  }, [activeTab?.path, requestSymbolMap]);

  const stageTab = useCallback(async (path: string) => {
    const tab = workspaceRef.current.tabs.find((item) => item.path === path);
    if (!tab || tab.status !== "draft") return true;
    const content = tab.draft;
    try {
      await invoke("vfs_write", { vpath: path, data: Array.from(new TextEncoder().encode(content)) });
      dispatch({ type: "MARK_STAGED", entries: [{ path, content }] });
      setStatus(`已暂存 ${path}`);
      return true;
    } catch (error) {
      setStatus(`无法暂存 ${path}：${error}`);
      return false;
    }
  }, []);

  const stageDrafts = useCallback(async (tabs: OpenTab[]) => {
    const entries = tabs
      .filter((tab) => tab.status === "draft")
      .map((tab) => ({ path: tab.path, content: tab.draft }));
    for (const entry of entries) {
      await invoke("vfs_write", { vpath: entry.path, data: Array.from(new TextEncoder().encode(entry.content)) });
    }
    if (entries.length) dispatch({ type: "MARK_STAGED", entries });
  }, []);

  const applyAll = useCallback(async () => {
    if (applyingRef.current) return false;
    applyingRef.current = true;
    setApplying(true);
    try {
      await stageDrafts(workspaceRef.current.tabs);
      await invoke("vfs_flush");
      dispatch({ type: "MARK_APPLIED" });
      try { setShaderIndex(await invoke<ShaderIndex>("shader_index")); } catch { /* keep the last usable index */ }
      setStatus("已将所有修改应用到游戏。");
      return true;
    } catch (error) {
      await refreshStaged().catch(() => {});
      void refreshProcess();
      setStatus(`无法应用修改：${error}`);
      return false;
    } finally {
      applyingRef.current = false;
      setApplying(false);
    }
  }, [refreshStaged, refreshProcess, stageDrafts]);

  const formatActive = useCallback(async () => {
    const tab = workspaceRef.current.tabs.find((item) => item.path === workspaceRef.current.activePath);
    if (!tab || !confirm("格式化可能改变排版并删除注释，继续？")) return;
    const extension = tab.path.split(".").pop()?.toLowerCase();
    const kind = extension === "material" ? "material" : extension === "json" ? "json" : "yaml";
    try { const draft = await invoke<string>("resource_format", { kind, text: tab.draft }); dispatch({ type: "EDIT_TAB", path: tab.path, draft }); setStatus(`已格式化 ${tab.path}`); }
    catch (error) { setStatus(`格式化失败：${error}`); }
  }, []);

  const openInclude = useCallback((target: string) => {
    const current = shaderIndex.files.find((file) => file.path === workspaceRef.current.activePath);
    const normalized = target.replace(/\\/g, "/");
    const resolved = current?.includes.find((path) => path === normalized || path.endsWith(`/${normalized}`));
    if (resolved) void selectFile(resolved); else setStatus(`未找到包含文件：${target}`);
  }, [selectFile, shaderIndex.files]);

  const revertActive = useCallback(async () => {
    if (applyingRef.current) return;
    const tab = workspaceRef.current.tabs.find((item) => item.path === workspaceRef.current.activePath);
    if (!tab) return;
    if (tab.status === "draft") {
      if (!confirm(`放弃 ${tab.path} 的未暂存修改？`)) return;
      dispatch({ type: "DISCARD_DRAFT", path: tab.path });
      return;
    }
    if (tab.status === "staged") {
      if (!confirm(`放弃已暂存的修改并还原 ${tab.path}？`)) return;
      const startingDraft = tab.draft;
      applyingRef.current = true;
      setApplying(true);
      try {
        await invoke("vfs_discard_path", { vpath: tab.path });
        const bytes = await invoke<ArrayBuffer>("vfs_read", { vpath: tab.path });
        const content = new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(bytes));
        const current = workspaceRef.current.tabs.find((item) => item.path === tab.path);
        if (!current || current.draft !== startingDraft) {
          await refreshStaged().catch(() => {});
          setStatus(`${tab.path} 在还原期间有新输入，已取消还原并保留当前草稿。`);
          return;
        }
        dispatch({ type: "REVERT_TAB", path: tab.path, content });
        setStatus(`已还原 ${tab.path}`);
      } catch (error) { setStatus(`无法还原 ${tab.path}：${error}`); }
      finally { applyingRef.current = false; setApplying(false); }
    }
  }, [refreshStaged]);

  const restoreTextBackup = useCallback(async (backupName: string) => {
    if (applyingRef.current) return false;
    const tab = workspaceRef.current.tabs.find((item) => item.path === workspaceRef.current.activePath);
    if (!tab || tab.status !== "clean") {
      setStatus("该文件有未应用的修改或当前不可编辑，请先应用或放弃修改，再恢复备份。");
      return false;
    }
    applyingRef.current = true;
    setApplying(true);
    try {
      await invoke("vfs_restore_backup", { vpath: tab.path, backupName });
      try {
        const bytes = await invoke<ArrayBuffer>("vfs_read", { vpath: tab.path });
        const content = new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(bytes));
        const current = workspaceRef.current.tabs.find((item) => item.path === tab.path);
        if (!current || current.status !== "clean") {
          setStatus(`${tab.path} 的状态已变化，已恢复磁盘备份但未刷新编辑器，请重新打开该文件。`);
          return true;
        }
        dispatch({ type: "REVERT_TAB", path: tab.path, content });
      } catch (decodeError) {
        dispatch({ type: "LOAD_ERROR", path: tab.path, requestId: tab.requestId, error: String(decodeError) });
        setStatus(`已恢复磁盘备份，但重新读取失败：${decodeError}`);
        return true;
      }
      setStatus(`已从备份恢复 ${tab.path}；恢复前的版本已自动备份。`);
      return true;
    } catch (error) {
      setStatus(`无法恢复备份：${error}`);
      return false;
    } finally {
      applyingRef.current = false;
      setApplying(false);
    }
  }, []);

  const discardAll = useCallback(async () => {
    if (applyingRef.current) return;
    if (!confirm("放弃所有草稿和暂存修改？此操作不可撤销。")) return;
    applyingRef.current = true;
    setApplying(true);
    try {
      const reloadable = workspaceRef.current.tabs
        .filter((tab) => ["clean", "draft", "staged"].includes(tab.status))
        .map((tab) => ({ path: tab.path, draft: tab.draft }));
      await invoke("vfs_discard");
      dispatch({ type: "SET_STAGED_PATHS", paths: [] });
      let retained = 0;
      for (const item of reloadable) {
        try {
          const bytes = await invoke<ArrayBuffer>("vfs_read", { vpath: item.path });
          const content = new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(bytes));
          const current = workspaceRef.current.tabs.find((tab) => tab.path === item.path);
          if (!current || current.draft !== item.draft) { retained += 1; continue; }
          dispatch({ type: "REVERT_TAB", path: item.path, content });
        } catch { retained += 1; }
      }
      setStatus(retained > 0 ? `已丢弃暂存修改；${retained} 个标签在重载期间有新输入或无法读取，已保留。` : "已放弃所有草稿和暂存修改。");
    } catch (error) { setStatus(`无法放弃修改：${error}`); }
    finally { applyingRef.current = false; setApplying(false); }
  }, []);

  const closeTab = useCallback((path: string) => {
    if (applyingRef.current) return;
    const tab = workspaceRef.current.tabs.find((item) => item.path === path);
    if (tab?.status === "draft") dispatch({ type: "SET_PENDING_NAVIGATION", pending: { kind: "close-tab", path } });
    else dispatch({ type: "CLOSE_TAB", path });
  }, []);

  const finishPending = useCallback(async (choice: "save" | "discard" | "cancel") => {
    const pending = workspaceRef.current.pendingNavigation;
    if (!pending || choice === "cancel") { dispatch({ type: "SET_PENDING_NAVIGATION", pending: null }); return; }
    if (applyingRef.current) return;
    applyingRef.current = true;
    setApplying(true);
    try {
      if (pending.kind === "close-tab") {
        if (choice === "save" && !await stageTab(pending.path)) return;
        dispatch({ type: "CLOSE_TAB", path: pending.path });
      } else {
        if (choice === "save") { await stageDrafts(workspaceRef.current.tabs); await invoke("vfs_flush"); }
        else await invoke("vfs_discard");
        dispatch({ type: "MARK_APPLIED" });
        if (pending.kind === "open-game") await performOpenGame(pending.path, pending.install);
        else await getCurrentWindow().destroy();
      }
      dispatch({ type: "SET_PENDING_NAVIGATION", pending: null });
    } catch (error) { setStatus(`无法处理未保存的修改：${error}`); }
    finally { applyingRef.current = false; setApplying(false); }
  }, [performOpenGame, stageDrafts, stageTab]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey)) return;
      if (workspaceRef.current.pendingNavigation || applyingRef.current) return;
      if (event.key.toLowerCase() === "p") { event.preventDefault(); setActiveView("files"); requestAnimationFrame(() => searchRef.current?.focus()); }
      if (event.key.toLowerCase() === "w" && workspaceRef.current.activePath) { event.preventDefault(); closeTab(workspaceRef.current.activePath); }
      if (event.key.toLowerCase() === "s") {
        event.preventDefault();
        if (event.shiftKey) void applyAll();
        else if (!(event.target as Element | null)?.closest?.(".cm-editor") && workspaceRef.current.activePath) void stageTab(workspaceRef.current.activePath);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [applyAll, closeTab, stageTab]);

  const startResize = (panel: "navWidth" | "treeWidth", event: React.PointerEvent) => {
    event.preventDefault();
    const startX = event.clientX;
    const startValue = workspace.layout[panel];
    const move = (moveEvent: PointerEvent) => {
      const max = panel === "navWidth" ? 320 : Math.max(260, window.innerWidth - (workspace.layout.navCollapsed ? 56 : workspace.layout.navWidth) - 360);
      const min = panel === "navWidth" ? 160 : 240;
      dispatch({ type: "SET_LAYOUT", layout: { [panel]: Math.min(max, Math.max(min, startValue + moveEvent.clientX - startX)) } });
    };
    const stop = () => { window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", stop); };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", stop);
  };

  const pending = workspace.pendingNavigation;
  const dialogText = pending?.kind === "close-tab" ? `关闭前是否保存 ${pending.path} 的修改？` : "继续前是否应用所有修改？";

  useEffect(() => {
    if (!pending) return;
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    cancelDialogRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if (applyingRef.current) return;
        event.preventDefault();
        dispatch({ type: "SET_PENDING_NAVIGATION", pending: null });
        return;
      }
      if (event.key !== "Tab" || !dialogRef.current) return;
      const buttons = Array.from(dialogRef.current.querySelectorAll<HTMLButtonElement>("button:not([disabled])"));
      if (buttons.length === 0) { event.preventDefault(); return; }
      const first = buttons[0];
      const last = buttons[buttons.length - 1];
      if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
      else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      previous?.focus?.();
    };
  }, [pending]);

  return (
    <div className="app-shell" style={{ "--nav-width": `${workspace.layout.navCollapsed ? 56 : workspace.layout.navWidth}px`, "--tree-width": `${workspace.layout.treeWidth}px` } as React.CSSProperties}>
      <Sidebar activeView={activeView} collapsed={workspace.layout.navCollapsed} onViewChange={(view) => { if (!applyingRef.current) setActiveView(view); }} onBrowse={browse} onToggle={() => dispatch({ type: "SET_LAYOUT", layout: { navCollapsed: !workspace.layout.navCollapsed } })} />
      {!workspace.layout.navCollapsed && <div className="resize-handle nav-resize" onPointerDown={(event) => startResize("navWidth", event)} />}
      <section className="panel-left">
        {activeView === "files" ? <ErrorBoundary label="文件树"><FileTree ref={searchRef} entries={entries} selected={workspace.activePath} onSelect={selectFile} expanded={expanded} onExpandedChange={setExpanded} /></ErrorBoundary> : <div className="settings-placeholder"><h2>{activeView === "graphics" ? "运行时" : activeView === "playground" ? "工作流" : activeView === "cache" ? "缓存工具" : activeView === "textures" ? "贴图工坊" : activeView === "voice" ? "语音包" : activeView === "voicecraft" ? "语音包制作" : activeView === "tts" ? "语音生成" : activeView === "unpack" ? "拆解 DVPL" : activeView === "help" ? "帮助" : "设置"}</h2><p className="muted">{gameInstall ? gameInstall.path : "请先打开游戏安装目录。"}</p>{shaderIndex.cycles.length > 0 && <p className="warning-banner">{shaderIndex.cycles.length} 个着色器包含循环。</p>}</div>}
      </section>
      <div className="resize-handle tree-resize" onPointerDown={(event) => startResize("treeWidth", event)} />
      {activeView === "files" && <ErrorBoundary label="编辑器"><Editor tabs={workspace.tabs} activePath={workspace.activePath} busy={applying} onActivate={(path) => { if (!applyingRef.current) dispatch({ type: "ACTIVATE_TAB", path }); }} onClose={closeTab} onEdit={(path, draft) => dispatch({ type: "EDIT_TAB", path, draft })} onStage={(path) => void stageTab(path)} onApplyAll={() => void applyAll()} onRestoreBackup={restoreTextBackup} onDiscardActive={() => void revertActive()} onDiscardAll={() => void discardAll()} hasUnsavedWork={hasUnsavedWork(workspace)} diagnostics={diagnostics} materialSummary={materialSummary} shaderInfo={activeShader} shaderCompletions={[...new Set([...shaderIndex.macros, "uniform", "property", "fragment_in", "fragment_out", "vertex_in", "vertex_out", "sampler2D", "samplerCUBE", "half", "half2", "half3", "half4", "float", "float2", "float3", "float4"])]} onFormat={() => void formatActive()} onOpenInclude={openInclude} symbolNavigation={workspace.symbolNavigation} onPreviewSymbol={previewSymbol} onPinSymbol={pinSymbol} onTogglePin={() => dispatch({ type: "SET_SYMBOL_PINNED", pinned: !workspace.symbolNavigation.pinned })} onClearSymbol={() => dispatch({ type: "CLEAR_SYMBOL_MAP" })} onPreviousOccurrence={() => navigateByOffset(-1)} onNextOccurrence={() => navigateByOffset(1)} onNavigateOccurrence={(occurrence) => void navigateOccurrence(occurrence)} onGoToDefinition={goToDefinition} onRevealHandled={() => dispatch({ type: "SET_REVEAL_TARGET", target: null })} /></ErrorBoundary>}
      {activeView === "graphics" && <div className="tool-host"><ErrorBoundary label="画质"><GraphicsView running={gameRunning} onStatus={setStatus} /></ErrorBoundary></div>}
      {activeView === "playground" && <div className="tool-host"><ErrorBoundary label="实验场"><PlaygroundView running={gameRunning} hasChanges={hasUnsavedWork(workspace)} onApply={applyAll} onRefreshProcess={refreshProcess} onStatus={setStatus} /></ErrorBoundary></div>}
      {activeView === "cache" && <div className="tool-host"><ErrorBoundary label="着色器缓存"><ShaderCacheView running={gameRunning} onStatus={setStatus} /></ErrorBoundary></div>}
      {activeView === "settings" && <ErrorBoundary label="设置"><SettingsView gamePath={gameInstall?.path ?? null} presenceEnabled={presenceEnabled} presenceStatus={presenceStatus} presenceBusy={presenceBusy} onPresenceChange={(enabled) => void changePresence(enabled)} /></ErrorBoundary>}
      {activeView === "textures" && <ErrorBoundary label="贴图工坊"><TextureView gamePath={gameInstall?.path ?? null} running={gameRunning} onStatus={setStatus} /></ErrorBoundary>}
      {activeView === "voice" && <ErrorBoundary label="语音包"><VoiceView gamePath={gameInstall?.path ?? null} running={gameRunning} onStatus={setStatus} /></ErrorBoundary>}
      {activeView === "voicecraft" && <ErrorBoundary label="语音制作"><VoiceCraftView gamePath={gameInstall?.path ?? null} running={gameRunning} onStatus={setStatus} /></ErrorBoundary>}
      {activeView === "tts" && <ErrorBoundary label="语音生成"><TtsView gamePath={gameInstall?.path ?? null} running={gameRunning} onStatus={setStatus} /></ErrorBoundary>}
      {activeView === "unpack" && <ErrorBoundary label="拆解 DVPL"><UnpackView gamePath={gameInstall?.path ?? null} onStatus={setStatus} /></ErrorBoundary>}
      {activeView === "help" && <ErrorBoundary label="使用指南"><HelpView firstRun={firstRun} onStart={finishTutorial} /></ErrorBoundary>}
      <StatusBar gameInstall={gameInstall} isDirty={workspace.stagedPaths.length > 0 || workspace.tabs.some((tab) => tab.status === "draft")} status={status} />

      {pending && <div className="modal-backdrop" role="presentation"><section ref={dialogRef} className="confirm-dialog" role="dialog" aria-modal="true" aria-labelledby="confirm-title"><h2 id="confirm-title">未保存的修改</h2><p>{dialogText}</p><div className="dialog-actions"><button ref={cancelDialogRef} className="ghost" disabled={applying} onClick={() => void finishPending("cancel")}>取消</button><button className="danger-btn" disabled={applying} onClick={() => void finishPending("discard")}>放弃</button><button className="primary" disabled={applying} onClick={() => void finishPending("save")}>{pending.kind === "close-tab" ? "暂存并关闭" : "全部应用"}</button></div></section></div>}
      {dropActive && <div className="drop-overlay"><div className="drop-overlay-card">松开文件以导入</div></div>}
    </div>
  );
}

export default App;
