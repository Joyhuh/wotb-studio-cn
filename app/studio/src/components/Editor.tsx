import { memo } from "react";
import type { OpenTab, SymbolNavigationState, SymbolOccurrence } from "../workspace";
import CodeEditor from "./CodeEditor";

type EditorProps = {
  tabs: OpenTab[];
  activePath: string | null;
  busy: boolean;
  onActivate: (path: string) => void;
  onClose: (path: string) => void;
  onEdit: (path: string, value: string) => void;
  onStage: (path: string) => void;
  onApplyAll: () => void;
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

function Editor({ tabs, activePath, busy, onActivate, onClose, onEdit, onStage, onApplyAll, onDiscardActive, onDiscardAll, hasUnsavedWork, diagnostics, materialSummary, shaderInfo, shaderCompletions, onFormat, onOpenInclude, symbolNavigation, onPreviewSymbol, onPinSymbol, onTogglePin, onClearSymbol, onPreviousOccurrence, onNextOccurrence, onNavigateOccurrence, onGoToDefinition, onRevealHandled }: EditorProps) {
  const active = tabs.find((tab) => tab.path === activePath) ?? null;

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
          <button className="primary" onClick={onApplyAll} disabled={busy || !hasUnsavedWork}>全部应用</button>
        </div>
      </div>

      <div className="editor-body">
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
