import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

type CacheEntry = { id: string; size: number; modified_ms: number; sha256: string; preview: string };
type Backup = { id: string; modified_ms: number; size: number };
type Comparison = { equal: boolean; size_a: number; size_b: number; differing_bytes: number; first_difference: number | null };

export default function ShaderCacheView({ running, onStatus }: { running: boolean; onStatus: (value: string) => void }) {
  const [entries, setEntries] = useState<CacheEntry[]>([]); const [backups, setBackups] = useState<Backup[]>([]);
  const [query, setQuery] = useState(""); const [a, setA] = useState(""); const [b, setB] = useState(""); const [comparison, setComparison] = useState<Comparison | null>(null);
  const [sort, setSort] = useState<"name" | "size" | "modified">("name");
  const refresh = useCallback(async () => { try { setEntries(await invoke("shader_cache_scan")); setBackups(await invoke("shader_cache_backups")); } catch (error) { onStatus(`缓存扫描失败：${error}`); } }, [onStatus]);
  useEffect(() => { void refresh(); }, [refresh]);
  const visible = useMemo(() => entries.filter((entry) => entry.id.toLowerCase().includes(query.toLowerCase())).sort((left, right) => sort === "size" ? right.size - left.size : sort === "modified" ? right.modified_ms - left.modified_ms : left.id.localeCompare(right.id)), [entries, query, sort]);
  const clear = async () => { if (!confirm("Move the current shader cache to a recoverable backup?")) return; try { const id = await invoke<string>("shader_cache_clear"); onStatus(`着色器缓存已移至 ${id}`); await refresh(); } catch (error) { onStatus(`清空缓存失败：${error}`); } };
  const exportEntry = async (id: string) => { const destination = await open({ directory: true, multiple: false }); if (typeof destination === "string") { await invoke("shader_cache_export", { id, destination }); onStatus(`已导出 ${id}`); } };
  const compare = async () => { if (a && b) setComparison(await invoke("shader_cache_compare", { a, b })); };
  const restore = async (id: string) => { if (!confirm(`还原 ${id}？当前缓存将另存为备份。`)) return; await invoke("shader_cache_restore", { id }); await refresh(); };
  const remove = async (id: string) => { if (!confirm(`永久删除 ${id}？`)) return; await invoke("shader_cache_delete_backup", { id }); await refresh(); };
  return <div className="tool-view"><header><div><h2>着色器缓存</h2><p>{entries.length} opaque compiled entries · {(entries.reduce((sum, item) => sum + item.size, 0) / 1024).toFixed(1)} KiB</p></div><div className="tool-actions"><button className="ghost" onClick={() => void refresh()}>刷新</button><button className="danger-btn" disabled={running} onClick={() => void clear()}>备份并清空</button></div></header>
    {running && <div className="warning-banner">游戏运行时禁止修改缓存。</div>}
    <div className="cache-compare"><select value={a} onChange={(e) => setA(e.target.value)}><option value="">第一个条目…</option>{entries.map((item) => <option key={item.id}>{item.id}</option>)}</select><select value={b} onChange={(e) => setB(e.target.value)}><option value="">第二个条目…</option>{entries.map((item) => <option key={item.id}>{item.id}</option>)}</select><button className="ghost" disabled={!a || !b} onClick={() => void compare()}>对比</button>{comparison && <span>{comparison.equal ? "完全相同" : `${comparison.differing_bytes} 字节不同；首个差异位于 ${comparison.first_difference}`}</span>}</div>
    <div className="cache-filter"><input className="tool-search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="过滤缓存条目…" /><select value={sort} onChange={(e) => setSort(e.target.value as typeof sort)}><option value="name">名称</option><option value="size">最大</option><option value="modified">最新</option></select></div>
    <div className="cache-table"><div className="cache-header"><span>名称</span><span>大小</span><span>SHA-256 / 头部</span><span /></div>{visible.map((entry) => <div className="cache-entry" key={entry.id}><code>{entry.id}</code><span>{entry.size.toLocaleString()} B</span><div><code>{entry.sha256.slice(0, 20)}…</code><small>{entry.preview}</small></div><button className="ghost" onClick={() => void exportEntry(entry.id)}>导出</button></div>)}</div>
    <section><h3>可恢复的缓存备份</h3><div className="backup-list">{backups.map((backup) => <div key={backup.id}><code>{backup.id}</code><span className="button-pair"><button className="ghost" disabled={running} onClick={() => void restore(backup.id)}>Restore</button><button className="danger-btn" disabled={running} onClick={() => void remove(backup.id)}>删除</button></span></div>)}</div></section>
  </div>;
}
