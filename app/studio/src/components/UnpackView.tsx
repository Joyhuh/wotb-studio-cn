import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

type DvplFile = { path: string; rel: string; size: number; ctype: number };
type Scan = { kind: string; root: string; files: DvplFile[]; total_size: number; types: Record<string, number> };
type Failed = { rel: string; error: string };
type Summary = { out_dir: string; ok: number; failed: Failed[]; bytes: number; cancelled: boolean; conflicts: string[]; total: number };
type Progress = { done: number; total: number; rel: string };

export type UnpackViewProps = {
  gamePath: string | null;
  onStatus: (message: string) => void;
};

function formatBytes(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

const TYPE_LABELS: Record<string, string> = {
  "0": "存储",
  "2": "LZ4",
  "4": "分块 LZ4（mod）",
  invalid: "无效",
};

const LIST_LIMIT = 200;

function UnpackView({ gamePath, onStatus }: UnpackViewProps) {
  const [scan, setScan] = useState<Scan | null>(null);
  const [outDir, setOutDir] = useState<string>("");
  const [busy, setBusy] = useState(false);
  const [summary, setSummary] = useState<Summary | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);

  const scanAt = useCallback(async (path: string) => {
    if (busy) return;
    setBusy(true);
    setSummary(null);
    try {
      const result = await invoke<Scan>("dvpl_scan", { path });
      setScan(result);
      onStatus(result.files.length ? `扫描完成：${result.files.length} 个 .dvpl 文件。` : "这个位置没有 .dvpl 文件。");
    } catch (error) {
      onStatus(`扫描失败：${error}`);
    } finally {
      setBusy(false);
    }
  }, [busy, onStatus]);

  const pickFile = useCallback(async () => {
    const picked = await open({ directory: false, multiple: false, filters: [{ name: "DVPL", extensions: ["dvpl"] }] });
    if (typeof picked !== "string") return;
    await scanAt(picked);
  }, [scanAt]);

  // 把 .dvpl 文件或文件夹直接拖进窗口即可设为拆解来源。
  useEffect(() => {
    const onDrop = (event: Event) => {
      if (busy) return;
      const paths = (event as CustomEvent<string[]>).detail ?? [];
      if (paths.length === 0) return;
      void scanAt(paths[0]);
    };
    window.addEventListener("dava:file-drop", onDrop);
    return () => window.removeEventListener("dava:file-drop", onDrop);
  }, [busy, scanAt]);

  const pickFolder = useCallback(async () => {
    const picked = await open({ directory: true, multiple: false });
    if (typeof picked !== "string") return;
    await scanAt(picked);
  }, [scanAt]);

  const pickOutDir = useCallback(async () => {
    const picked = await open({ directory: true, multiple: false });
    if (typeof picked === "string") setOutDir(picked);
  }, []);

  const start = useCallback(async () => {
    if (busy || !scan || !outDir) return;
    setBusy(true);
    setSummary(null);
    setProgress(null);
    let unlisten: (() => void) | null = null;
    try {
      unlisten = await listen<Progress>("unpack-progress", (event) => setProgress(event.payload));
      const run = (overwrite: boolean) => invoke<Summary>("dvpl_unpack_files", { src: scan.root, outDir, overwrite });
      let result = await run(false);
      if (result.conflicts.length > 0) {
        const sample = result.conflicts.slice(0, 5).join("\n");
        const more = result.conflicts.length > 5 ? `\n…以及另外 ${result.conflicts.length - 5} 个文件` : "";
        if (!confirm(`输出目录已有 ${result.conflicts.length} 个同名文件：\n${sample}${more}\n\n覆盖前会先备份这些文件，确定继续吗？`)) {
          onStatus("已取消：没有覆盖任何已有文件。");
          return;
        }
        result = await run(true);
      }
      setSummary(result);
      onStatus(result.cancelled ? `拆解已取消：已成功 ${result.ok} 个文件。` : `拆解完成：成功 ${result.ok} 个${result.failed.length ? `，失败 ${result.failed.length} 个` : ""}。`);
    } catch (error) {
      onStatus(`拆解失败：${error}`);
    } finally {
      unlisten?.();
      setProgress(null);
      setBusy(false);
    }
  }, [busy, onStatus, outDir, scan]);

  const cancel = useCallback(async () => {
    try {
      await invoke("dvpl_unpack_cancel");
      onStatus("正在取消拆解，当前文件写完后停止…");
    } catch (error) {
      onStatus(`取消失败：${error}`);
    }
  }, [onStatus]);

  return (
    <div className="tool-host">
      <div className="tool-view unpack-view">
        <header>
          <div>
            <h3>拆解 DVPL</h3>
            <p className="unpack-sub">把 .dvpl 解包成原始文件，导出到你想放的文件夹。只读导出，不会改动游戏目录。</p>
          </div>
        </header>

        <section className="unpack-step">
          <h4>1. 选择要拆解的内容</h4>
          <div className="unpack-picker">
            <button className="ghost" onClick={() => void pickFile()} disabled={busy}>选择 .dvpl 文件…</button>
            <button className="ghost" onClick={() => void pickFolder()} disabled={busy}>选择文件夹…</button>
            {gamePath && <span className="muted">游戏目录：{gamePath}</span>}
          </div>
          <p className="muted">也可以把 .dvpl 文件或文件夹直接拖进窗口。</p>
          {scan && (
            <div className="unpack-summary">
              <div className="unpack-line">
                <code>{scan.root}</code>
                <span>{scan.files.length} 个文件 · {formatBytes(scan.total_size)}</span>
              </div>
              <div className="unpack-types">
                {Object.entries(scan.types).map(([type, count]) => (
                  <span key={type} className="unpack-chip">{TYPE_LABELS[type] ?? `type ${type}`} × {count}</span>
                ))}
              </div>
              <ul className="unpack-list">
                {scan.files.slice(0, LIST_LIMIT).map((file) => (
                  <li key={file.path}>
                    <span className="unpack-rel">{file.rel}</span>
                    <span className="unpack-meta">{formatBytes(file.size)} · {TYPE_LABELS[String(file.ctype)] ?? `type ${file.ctype}`}</span>
                  </li>
                ))}
              </ul>
              {scan.files.length > LIST_LIMIT && <p className="muted">还有 {scan.files.length - LIST_LIMIT} 个文件未列出，拆解时会全部处理。</p>}
            </div>
          )}
        </section>

        <section className="unpack-step">
          <h4>2. 选择输出位置</h4>
          <div className="unpack-picker">
            <button className="ghost" onClick={() => void pickOutDir()} disabled={busy}>选择输出文件夹…</button>
            {outDir && <code>{outDir}</code>}
          </div>
          {!outDir && <p className="muted">解包后的文件会放到这里，保持原来的目录结构。</p>}
        </section>

        <section className="unpack-step">
          <h4>3. 开始拆解</h4>
          <div className="unpack-actions">
            <button className="primary" onClick={() => void start()} disabled={busy || !scan || !outDir}>
              {busy ? (progress ? `拆解中 ${progress.done}/${progress.total}…` : "处理中…") : "开始拆解"}
            </button>
            {busy && <button className="ghost" onClick={() => void cancel()}>取消</button>}
            <span className="muted">只解出文件，不会修改游戏里的任何内容。</span>
          </div>
          {busy && progress && (
            <p className="muted">正在拆解 {progress.done}/{progress.total}：{progress.rel}</p>
          )}
          {summary && (
            <div className="unpack-result">
              <p>{summary.cancelled ? "已取消。" : "拆解完成。"}成功 <b>{summary.ok}</b> 个，共 {formatBytes(summary.bytes)}；失败 <b>{summary.failed.length}</b> 个。</p>
              {summary.failed.length > 0 && (
                <ul className="unpack-list">
                  {summary.failed.map((item) => (
                    <li key={item.rel}>
                      <span className="unpack-rel">{item.rel}</span>
                      <span className="unpack-meta">{item.error}</span>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}

export default UnpackView;
