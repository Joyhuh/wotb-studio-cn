import { memo, useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { OpenTab, SymbolNavigationState, SymbolOccurrence } from "../workspace";
import CodeEditor from "./CodeEditor";

type TextBackup = { name: string; stamp: number; seq: number; size: number; original: boolean };
/** Original backup plus the two most recent ones. */
const BACKUP_KEEP = 3;
const formatBytes = (bytes: number) => bytes < 1024 ? `${bytes} B` : bytes < 1024 * 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
const formatStamp = (stamp: number) => new Date(stamp > 1e12 ? stamp : stamp * 1000).toLocaleString();

type EditorProps = {
  tabs: OpenTab[];
  activePath: string | null;
  busy: boolean;
  onActivate: (path: string) => void;
  onClose: (path: string) => void;
  onEdit: (path: string, value: string) => void;
  onStage: (path: string) => void;
  onApplyAll: () => void;
  onRestoreBackup: (backupName: string) => Promise<boolean>;
  onDiscardActive: () => void;
  onDiscardAll: () => void;
  hasUnsavedWork: boolean;
  diagnostics: Array<{ severity: string; message: string; line: number; column: number }>;
  materialSummary: MaterialSummary | null;
  shaderInfo: ShaderFileInfo | null;
  shaderCompletions: string[];
  onFormat: () => void;
  onOpenInclude: (target: string) => void;
  symbolNavigation: SymbolNavigationState;
  onPreviewSymbol: (symbol: string | null) => void;
  onPinSymbol: (symbol: string) => void;
  onTogglePin: () => void;
  onClearSymbol: () => void;
  onPreviousOccurrence: () => void;
  onNextOccurrence: () => void;
  onNavigateOccurrence: (occurrence: SymbolOccurrence) => void;
  onGoToDefinition: () => void;
  onRevealHandled: () => void;
};

export type MaterialSummary = { shader: string | null; layers: string[]; unique_defines: string[]; ignore_defines: string[]; render_state: Record<string, unknown>; passes: string[]; presets: string[] };
export type ShaderFileInfo = { path: string; includes: string[]; missing_includes: string[]; defines: string[]; conditions: string[]; properties: string[]; uniforms: string[]; entry_points: string[] };

const fileName = (path: string) => path.split("/").pop() ?? path;

function Editor({ tabs, activePath, busy, onActivate, onClose, onEdit, onStage, onApplyAll, onRestoreBackup, onDiscardActive, onDiscardAll, hasUnsavedWork, diagnostics, materialSummary, shaderInfo, shaderCompletions, onFormat, onOpenInclude, symbolNavigation, onPreviewSymbol, onPinSymbol, onTogglePin, onClearSymbol, onPreviousOccurrence, onNextOccurrence, onNavigateOccurrence, onGoToDefinition, onRevealHandled }: EditorProps) {
  const active = tabs.find((tab) => tab.path === activePath) ?? null;
  const [backupOpen, setBackupOpen] = useState(false);
  const [backups, setBackups] = useState<TextBackup[] | null>(null);
  const [backupLoading, setBackupLoading] = useState(false);
  const [backupBusy, setBackupBusy] = useState(false);
  const [backupError, setBackupError] = useState<string | null>(null);
  const [backupNotice, setBackupNotice] = useState<string | null>(null);
  const [confirmRestore, setConfirmRestore] = useState<string | null>(null);
  const [confirmPrune, setConfirmPrune] = useState(false);
  const backupRequest = useRef(0);
  const activePathForBackup = active?.path ?? null;
  const dirtyActive = !!active && (active.status === "draft" || active.status === "staged");
  const canRestore = !!active && active.status === "clean" && !busy;

  const loadBackups = useCallback(async () => {
    if (!activePathForBackup) return;
    const request = ++backupRequest.current;
    setBackupLoading(true);
    setBackupError(null);
    try {
      const list = await invoke<TextBackup[]>("vfs_backups", { vpath: activePathForBackup });
      if (backupRequest.current === request) setBackups(list);
    } catch (error) {
      if (backupRequest.current === request) { setBackups(null); setBackupError(String(error)); }
    } finally {
      if (backupRequest.current === request) setBackupLoading(false);
    }
  }, [activePathForBackup]);

  useEffect(() => {
    backupRequest.current += 1;
    setBackupOpen(false);
    setBackups(null);
    setBackupError(null);
    setBackupNotice(null);
    setBackupLoading(false);
    setConfirmRestore(null);
    setConfirmPrune(false);
  }, [activePathForBackup]);

  useEffect(() => {
    if (!backupOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !backupBusy) {
        setConfirmRestore(null);
        setConfirmPrune(false);
        setBackupOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [backupOpen, backupBusy]);

  const toggleBackups = () => {
    if (backupOpen) {
      setConfirmRestore(null);
      setConfirmPrune(false);
      setBackupOpen(false);
      return;
    }
    setBackupOpen(true);
    setBackupNotice(null);
    void loadBackups();
  };

  const restoreSelected = async (name: string) => {
    if (!active || backupBusy || busy) return;
    setBackupBusy(true);
    setBackupError(null);
    setBackupNotice(null);
    try {
      const restored = await onRestoreBackup(name);
      if (restored) {
        setConfirmRestore(null);
        setBackupNotice("已恢复该备份。恢复前的版本已自动另存为一份新备份。");
        await loadBackups();
      } else {
        setBackupError("恢复未完成，请查看底部状态栏。");
      }
    } finally {
      setBackupBusy(false);
    }
  };

  const pruneOld = async () => {
    if (!active || backupBusy) return;
    setBackupBusy(true);
    setBackupError(null);
    setBackupNotice(null);
    try {
      const removed = await invoke<number>("vfs_prune_backups", { vpath: active.path, keep: BACKUP_KEEP });
      setConfirmPrune(false);
      setBackupNotice(`已清理 ${removed} 份旧备份（保留最早的原版与最近 ${BACKUP_KEEP - 1} 份）。`);
      await loadBackups();
    } catch (error) {
      setBackupError(String(error));
    } finally {
      setBackupBusy(false);
    }
  };

  return (
    <main className="editor">
      <div className="tabbar" role="tablist" aria-label="打开的文件">
        {tabs.map((tab) => (
          <div key={tab.path} className={`tab${tab.path === activePath ? " active" : ""}`} role="tab" aria-selected={tab.path === activePath}>
            <button className="tab-select" title={tab.path} disabled={busy} onClick={() => onActivate(tab.path)}>
              <span className={`tab-dot ${tab.status}`} />
              <span>{fileName(tab.path)}</span>
            </button>
            <button className="tab-close" aria-label={`Close ${fileName(tab.path)}`} disabled={busy} onClick={() => onClose(tab.path)}>×</button>
          </div>
        ))}
      </div>

      <div className="editor-toolbar">
        <div className="editor-title" title={active?.path}>{active?.path ?? "未选择文件"}</div>
        <div className="editor-actions">
          <button className="ghost" onClick={onDiscardActive} disabled={busy || !active || !["draft", "staged"].includes(active.status)}>还原</button>
          <button className="ghost" onClick={onDiscardAll} disabled={busy || !hasUnsavedWork}>全部放弃</button>
          <button className="ghost" onClick={onFormat} disabled={busy || !active || !/\.(ya?ml|json|material)$/i.test(active.path)}>格式化</button>
          <button className="ghost" onClick={() => active && onStage(active.path)} disabled={busy || !active || active.status !== "draft"}>暂存</button>
          <button className="ghost" onClick={toggleBackups} disabled={busy || !active || !["clean", "draft", "staged"].includes(active.status)} title="查看并恢复应用修改前的自动备份">备份</button>
          <button className="primary" onClick={onApplyAll} disabled={busy || !hasUnsavedWork}>全部应用</button>
        </div>
      </div>

      <div className="editor-body">
        <div className="editor-main">
        {!active && <div className="editor-empty"><strong>打开一个资源开始</strong><span>使用 Data 树或按 Ctrl+P 搜索。</span></div>}
        {active?.status === "loading" && <div className="editor-empty">正在加载 {active.path}…</div>}
        {active?.status === "binary" && <div className="editor-empty"><strong>二进制资源</strong><span>{active.binarySize?.toLocaleString()} 字节 · 暂不支持只读预览。</span></div>}
        {active?.status === "error" && <div className="editor-empty error"><strong>无法打开资源</strong><span>{active.error}</span></div>}
        {active && ["clean", "draft", "staged"].includes(active.status) && <div className={`editor-content${materialSummary || shaderInfo || diagnostics.length || symbolNavigation.symbol ? " with-inspector" : ""}`}>
          <CodeEditor path={active.path} value={active.draft} readOnly={busy} onChange={(value) => onEdit(active.path, value)} onStage={() => onStage(active.path)} diagnostics={diagnostics} completions={shaderCompletions} onOpenInclude={onOpenInclude} navigationSymbol={symbolNavigation.symbol} navigationOccurrences={symbolNavigation.map?.occurrences} navigationCurrentIndex={symbolNavigation.currentIndex} onCursorSymbol={onPreviewSymbol} onNavigateOccurrence={onNavigateOccurrence} onGoToDefinition={onGoToDefinition} revealTarget={symbolNavigation.reveal} onRevealHandled={onRevealHandled} />
          {(materialSummary || shaderInfo || diagnostics.length > 0 || symbolNavigation.symbol) && <aside className="resource-inspector">
            {symbolNavigation.symbol && <SymbolNavigation navigation={symbolNavigation} onTogglePin={onTogglePin} onClear={onClearSymbol} onPrevious={onPreviousOccurrence} onNext={onNextOccurrence} onNavigate={onNavigateOccurrence} />}
            {diagnostics.length > 0 && <section><h3>诊断</h3>{diagnostics.map((item, index) => <div className="diagnostic" key={`${item.line}-${index}`}>L{item.line}:{item.column} {item.message}</div>)}</section>}
            {materialSummary && <><section><h3>材质</h3><InspectorRow label="着色器" values={materialSummary.shader ? [materialSummary.shader] : []} /><InspectorRow label="图层" values={materialSummary.layers} /><InspectorRow label="宏定义" values={materialSummary.unique_defines} /><InspectorRow label="忽略" values={materialSummary.ignore_defines} /><InspectorRow label="渲染状态" values={Object.entries(materialSummary.render_state ?? {}).map(([key, value]) => `${key}: ${String(value)}`)} /></section><section><h3>渲染通道</h3><div>{materialSummary.passes.join(", ") || "无"}</div><h3>预设</h3><div>{materialSummary.presets.join(", ") || "无"}</div></section></>}
            {shaderInfo && <section><h3>着色器结构</h3><InspectorRow label="包含" values={shaderInfo.includes} /><InspectorRow label="缺失" values={shaderInfo.missing_includes} /><InspectorRow label="宏定义" values={shaderInfo.defines} onSelect={onPinSymbol} /><InspectorRow label="条件" values={shaderInfo.conditions} onSelect={onPinSymbol} /><InspectorRow label="属性" values={shaderInfo.properties} onSelect={onPinSymbol} /><InspectorRow label="Uniform 变量" values={shaderInfo.uniforms} onSelect={onPinSymbol} /><InspectorRow label="入口" values={shaderInfo.entry_points} onSelect={onPinSymbol} /></section>}
          </aside>}
        </div>}
        </div>
        {backupOpen && active && (
          <aside className="text-backup-panel" aria-label="文件备份">
            <div className="backup-panel-head">
              <div><h3>文件备份</h3><small title={active.path}>{fileName(active.path)}</small></div>
              <div className="dialog-actions">
                <button className="ghost" disabled={busy || backupBusy || backupLoading} onClick={() => { setConfirmRestore(null); setConfirmPrune(false); void loadBackups(); }}>刷新</button>
                <button className="ghost" aria-label="关闭备份面板" disabled={backupBusy} onClick={() => setBackupOpen(false)}>关闭</button>
              </div>
            </div>
            <p className="muted backup-help">每次应用修改前都会自动备份原文件。恢复会覆盖磁盘上的当前版本，并在恢复前再次备份当前版本。</p>
            {dirtyActive && <div className="navigation-notice">此文件有未应用的修改。请先应用或放弃修改，再恢复备份。</div>}
            {backupError && <div className="diagnostic">{backupError}</div>}
            {backupNotice && <div className="navigation-notice" role="status">{backupNotice}</div>}
            {backupLoading && <p className="muted">正在读取备份…</p>}
            {!backupLoading && backups && backups.length === 0 && <p className="muted">还没有备份。首次应用修改时会生成第一份备份。</p>}
            {!backupLoading && backups && backups.length > 0 && (
              <>
                <div className="backup-list">
                  {backups.map((item) => (
                    <div key={item.name}>
                      <span className="backup-meta">
                        <code>{item.original ? "原版（最早保留）" : "修改前备份"}</code>
                        <small>{formatStamp(item.stamp)} · {formatBytes(item.size)}</small>
                      </span>
                      {confirmRestore === item.name ? (
                        <span className="backup-confirm">
                          <button className="danger-btn" disabled={busy || backupBusy || !canRestore} onClick={() => void restoreSelected(item.name)}>{backupBusy ? "恢复中…" : "确认恢复"}</button>
                          <button className="ghost" disabled={backupBusy} onClick={() => setConfirmRestore(null)}>取消</button>
                        </span>
                      ) : (
                        <button className="ghost" disabled={busy || backupBusy || !canRestore} onClick={() => { setConfirmPrune(false); setConfirmRestore(item.name); }}>恢复</button>
                      )}
                    </div>
                  ))}
                </div>
                {confirmRestore && <p className="muted backup-confirm-note">“确认恢复”会用所选备份覆盖当前磁盘文件；恢复前会自动保留当前版本。</p>}
                {confirmPrune ? (
                  <div className="backup-prune-confirm">
                    <p>将保留最早的原版备份和最近 {BACKUP_KEEP - 1} 份，其余旧备份会永久删除。</p>
                    <div className="dialog-actions">
                      <button className="danger-btn" disabled={busy || backupBusy} onClick={() => void pruneOld()}>{backupBusy ? "清理中…" : "确认清理"}</button>
                      <button className="ghost" disabled={backupBusy} onClick={() => setConfirmPrune(false)}>取消</button>
                    </div>
                  </div>
                ) : backups.length > BACKUP_KEEP && (
                  <button className="ghost backup-prune" disabled={busy || backupBusy} onClick={() => { setConfirmRestore(null); setConfirmPrune(true); }}>清理旧备份…</button>
                )}
              </>
            )}
          </aside>
        )}
      </div>
    </main>
  );
}

function SymbolNavigation({ navigation, onTogglePin, onClear, onPrevious, onNext, onNavigate }: { navigation: SymbolNavigationState; onTogglePin: () => void; onClear: () => void; onPrevious: () => void; onNext: () => void; onNavigate: (occurrence: SymbolOccurrence) => void }) {
  const grouped = new Map<string, SymbolOccurrence[]>();
  for (const occurrence of navigation.map?.occurrences ?? []) grouped.set(occurrence.path, [...(grouped.get(occurrence.path) ?? []), occurrence]);
  return <section className="symbol-navigation"><div className="symbol-navigation-title"><h3>{navigation.symbol}</h3><div><button className={`icon-btn${navigation.pinned ? " active" : ""}`} onClick={onTogglePin} title={navigation.pinned ? "取消固定符号" : "固定符号"}>⌖</button><button className="icon-btn" onClick={onPrevious} title="上一处">↑</button><button className="icon-btn" onClick={onNext} title="下一处">↓</button><button className="icon-btn" onClick={onClear} title="清除映射">×</button></div></div>
    {navigation.loading && <p className="muted">正在映射包含图…</p>}{navigation.error && <div className="diagnostic">{navigation.error}</div>}
    {navigation.map?.truncated && <div className="navigation-notice">结果已截断至 2,000 处。</div>}
    {(navigation.map?.missing_includes.length ?? 0) > 0 && <div className="navigation-notice">{navigation.map!.missing_includes.length} 个缺失的包含已排除。</div>}
    {(navigation.map?.cycles.length ?? 0) > 0 && <div className="navigation-notice">{navigation.map!.cycles.length} 个包含循环已处理。</div>}
    {[...grouped].map(([path, occurrences]) => <div className="occurrence-group" key={path}><strong>{path}</strong>{occurrences.map((occurrence) => <button key={`${occurrence.line}:${occurrence.column}:${occurrence.kind}`} onClick={() => onNavigate(occurrence)}><span>{isDeclarationKind(occurrence.kind) ? "◆" : "•"} L{occurrence.line}:{occurrence.column}</span><code>{occurrence.preview}</code></button>)}</div>)}
    {!navigation.loading && navigation.map && navigation.map.occurrences.length === 0 && <p className="muted">该包含范围内没有已索引的声明。</p>}
  </section>;
}

const isDeclarationKind = (kind: SymbolOccurrence["kind"]) => kind.endsWith("_declaration") || kind === "macro_definition";

function InspectorRow({ label, values, onSelect }: { label: string; values: string[]; onSelect?: (value: string) => void }) {
  return <div className="inspector-row"><span>{label}</span><div>{values.length ? values.map((value) => onSelect ? <button className="inspector-link" key={value} onClick={() => onSelect(value)}>{value}</button> : <code key={value}>{value}</code>) : "—"}</div></div>;
}

export default memo(Editor);
