import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";

interface TankDto {
  path: string;
  name: string;
  nation: string;
}

interface SlotDto {
  slot: string;
  label: string;
  rel_path: string;
  kind: string;
  width: number;
  height: number;
  mips: number;
  format: string;
  size: number;
  modified: boolean;
}

interface BackupDto {
  rel_path: string;
  backup_rel: string;
  size: number;
  stamp: number;
}

interface AppliedSlot {
  slot: string;
  rel_path: string;
  bytes: number;
  width: number;
  height: number;
}

interface ApplyResult {
  applied: AppliedSlot[];
  backups: string[];
}

interface TextureViewProps {
  gamePath: string | null;
  running: boolean;
  onStatus: (message: string) => void;
}

const SIZE_OPTIONS = [
  ["orig", "原始尺寸"],
  ["1024", "1024 × 1024"],
  ["2048", "2048 × 2048"],
  ["4096", "4096 × 4096"],
] as const;

const EFFECT_OPTIONS = [
  ["direct", "直接替换"],
  ["color", "色彩主题化"],
  ["underlay", "底纹叠加"],
  ["decal", "中央贴花"],
] as const;

const EFFECT_HINTS: Record<string, string> = {
  direct: "图片原样替换整张贴图（图案会被游戏 UV 切割，适合无缝图案/纯色）。",
  color: "把图片的色调迁移到坦克上，保留原有金属细节和明暗，整体最干净。",
  underlay: "图片作为底纹铺满整张贴图后按强度混合，图案会随 UV 分布到车身各处。",
  decal: "图片按位置/大小放到贴图上、边缘羽化后叠加，可手动调整水平/垂直位置与大小，适合把主体图案放在车体中段。",
};

const ADVANCED_SLOTS = new Set(["normal", "pbr_normal", "pbr_rm", "pbr_mask", "pbr_misc", "camo"]);

function formatStamp(stamp: number) {
  const ms = stamp > 1e12 ? stamp : stamp * 1000;
  return new Date(ms).toLocaleString();
}

function formatBytes(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

const COMPOSE_KEY = "dava-resource-studio.compose.v1";

function readComposePrefs(): Partial<Record<"mode" | "strength" | "centerX" | "centerY" | "scale", string | number>> {
  try {
    return JSON.parse(localStorage.getItem(COMPOSE_KEY) ?? "null") ?? {};
  } catch {
    return {};
  }
}

function TextureView({ gamePath, running, onStatus }: TextureViewProps) {
  const [tanks, setTanks] = useState<TankDto[]>([]);
  const [filter, setFilter] = useState("");
  const [tank, setTank] = useState<TankDto | null>(null);
  const [slots, setSlots] = useState<SlotDto[]>([]);
  const [previews, setPreviews] = useState<Record<string, string>>({});
  const [selected, setSelected] = useState<Set<string>>(() => new Set(["diffuse"]));
  const [png, setPng] = useState<string | null>(null);
  const [sizeMode, setSizeMode] = useState("orig");
  const [backups, setBackups] = useState<BackupDto[]>([]);
  const [busy, setBusy] = useState(false);
  const [mode, setMode] = useState(String(readComposePrefs().mode ?? "direct"));
  const [strength, setStrength] = useState(Number(readComposePrefs().strength ?? 60));
  const [centerX, setCenterX] = useState(Number(readComposePrefs().centerX ?? 50));
  const [centerY, setCenterY] = useState(Number(readComposePrefs().centerY ?? 50));
  const [scale, setScale] = useState(Number(readComposePrefs().scale ?? 50));
  const [composedPreview, setComposedPreview] = useState<string | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const tankRef = useRef<TankDto | null>(null);
  const tankRequest = useRef(0);

  // 记住上次的合成参数，下次打开贴图工坊自动恢复。
  useEffect(() => {
    localStorage.setItem(COMPOSE_KEY, JSON.stringify({ mode, strength, centerX, centerY, scale }));
  }, [mode, strength, centerX, centerY, scale]);

  const refreshBackups = useCallback(async () => {
    if (!gamePath) {
      setBackups([]);
      return;
    }
    try {
      setBackups(await invoke<BackupDto[]>("texture_backups", { root: gamePath }));
    } catch (error) {
      onStatus(String(error));
    }
  }, [gamePath, onStatus]);

  const pruneBackups = async () => {
    if (!gamePath) return;
    if (!confirm("清理旧贴图备份？每个文件会保留最早的原版备份和最近 2 份备份，其余删除。")) return;
    try {
      const removed = await invoke<number>("texture_backups_prune", { root: gamePath, keep: 3 });
      onStatus(removed > 0 ? `已清理 ${removed} 个旧备份。` : "没有需要清理的旧备份。");
      await refreshBackups();
    } catch (error) {
      onStatus(String(error));
    }
  };

  const refreshTank = useCallback(async (target: TankDto, requestId: number) => {
    if (!gamePath) return;
    try {
      const list = await invoke<SlotDto[]>("tank_slots", { root: gamePath, tank: target.path });
      if (requestId !== tankRequest.current || tankRef.current?.path !== target.path) return;
      setSlots(list);
      const thumbs: Record<string, string> = {};
      for (const slot of list) {
        try {
          const thumb = await invoke<string>("texture_preview", { root: gamePath, relPath: slot.rel_path });
          if (requestId !== tankRequest.current || tankRef.current?.path !== target.path) return;
          thumbs[slot.rel_path] = thumb;
        } catch {
          thumbs[slot.rel_path] = "";
        }
      }
      if (requestId !== tankRequest.current || tankRef.current?.path !== target.path) return;
      setPreviews(thumbs);
    } catch (error) {
      if (requestId === tankRequest.current) onStatus(String(error));
    }
  }, [gamePath, onStatus]);

  useEffect(() => {
    if (!gamePath) {
      setTanks([]);
      setTank(null);
      tankRef.current = null;
      tankRequest.current += 1;
      setSlots([]);
      setPreviews({});
      return;
    }
    let cancelled = false;
    void invoke<TankDto[]>("tank_list", { root: gamePath })
      .then((list) => { if (!cancelled) setTanks(list); })
      .catch((error) => onStatus(String(error)));
    void refreshBackups();
    return () => { cancelled = true; };
  }, [gamePath, onStatus, refreshBackups]);

  const selectTank = async (next: TankDto) => {
    if (busy) return;
    const token = ++tankRequest.current;
    tankRef.current = next;
    setTank(next);
    setSlots([]);
    setPreviews({});
    setPng(null);
    setComposedPreview(null);
    setSelected(new Set(["diffuse"]));
    await refreshTank(next, token);
  };

  const pickPng = async () => {
    const picked = await open({ multiple: false, filters: [{ name: "图片", extensions: ["png", "jpg", "jpeg"] }] });
    if (typeof picked === "string") setPng(picked);
  };

  // 直接把图片拖进窗口也能当作「要替换的图片」。
  useEffect(() => {
    const onDrop = (event: Event) => {
      const paths = (event as CustomEvent<string[]>).detail ?? [];
      const image = paths.find((item) => /\.(png|jpe?g)$/i.test(item));
      if (!image) {
        onStatus("拖入的文件不是支持的图片（支持 PNG / JPG）。");
        return;
      }
      setPng(image);
      onStatus(`已接收图片：${image.split(/[\\/]/).pop()}`);
    };
    window.addEventListener("dava:file-drop", onDrop);
    return () => window.removeEventListener("dava:file-drop", onDrop);
  }, [onStatus]);

  const toggleSlot = (slot: string) => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(slot)) next.delete(slot);
      else next.add(slot);
      return next;
    });
  };

  // 效果 / 强度 / 图片 / 选中槽位变化时刷新合成预览（防抖 150ms）。
  useEffect(() => {
    if (!gamePath || !png || mode === "direct") {
      setComposedPreview(null);
      return;
    }
    const first = slots.find((slot) => selected.has(slot.slot));
    if (!first) {
      setComposedPreview(null);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      setPreviewBusy(true);
      void invoke<string>("texture_compose_preview", {
        root: gamePath,
        relPath: first.rel_path,
        pngPath: png,
        effect: mode,
        strength: strength / 100,
        centerX: centerX / 100,
        centerY: centerY / 100,
        scale: scale / 100,
      })
        .then((b64) => { if (!cancelled) setComposedPreview(b64); })
        .catch((error) => { if (!cancelled) { onStatus(String(error)); setComposedPreview(null); } })
        .finally(() => { if (!cancelled) setPreviewBusy(false); });
    }, 150);
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [gamePath, png, mode, strength, centerX, centerY, scale, slots, selected, onStatus]);

  /// 把当前选中槽位（或第一个槽位）的整张贴图导出为 PNG，供外部工具编辑。
  const exportTemplate = async () => {
    if (!gamePath) return;
    const first = slots.find((slot) => selected.has(slot.slot)) ?? slots[0];
    if (!first) return;
    const defaultName = (first.rel_path.split("/").pop() ?? "template").replace(/\.dvpl$/, "");
    const target = await save({ defaultPath: defaultName, filters: [{ name: "PNG 模板", extensions: ["png"] }] });
    if (typeof target !== "string") return;
    try {
      const bytes = await invoke<number>("texture_export_template", { root: gamePath, relPath: first.rel_path, outPath: target });
      onStatus(`模板已导出：${target}（${formatBytes(bytes)}）`);
    } catch (error) {
      onStatus(`导出失败：${String(error)}`);
    }
  };

  /// 把当前合成结果导出为 PNG（原尺寸），方便预览或分享。
  const exportComposed = async () => {
    if (!gamePath || !png) return;
    const first = slots.find((slot) => selected.has(slot.slot)) ?? slots[0];
    if (!first) return;
    const defaultName = `composed_${(first.rel_path.split("/").pop() ?? "texture").replace(/\.dvpl$/, "")}.png`;
    const target = await save({ defaultPath: defaultName, filters: [{ name: "PNG 图片", extensions: ["png"] }] });
    if (typeof target !== "string") return;
    try {
      const bytes = await invoke<number>("texture_export_composed", {
        root: gamePath,
        relPath: first.rel_path,
        pngPath: png,
        effect: mode,
        strength: strength / 100,
        centerX: centerX / 100,
        centerY: centerY / 100,
        scale: scale / 100,
        outPath: target,
      });
      onStatus(`合成结果已导出：${target}（${formatBytes(bytes)}）`);
    } catch (error) {
      onStatus(`导出失败：${String(error)}`);
    }
  };

  const apply = async () => {
    if (busy || !gamePath || !tank || !png || selected.size === 0) return;
    const advancedSelected = [...selected].filter((slot) => ADVANCED_SLOTS.has(slot));
    if (advancedSelected.length > 0 && !confirm(`已选择需要专用贴图的槽位：${advancedSelected.join("、")}。用普通图片直接替换法线 / 粗糙度 / 遮罩 / 杂项可能导致光照或材质异常，仍要继续？`)) return;
    setBusy(true);
    const appliedTankPath = tank.path;
    try {
      const size = sizeMode === "orig" ? null : Number(sizeMode);
      const result = mode === "direct"
        ? await invoke<ApplyResult>("texture_apply", {
            root: gamePath,
            tank: tank.path,
            slots: [...selected],
            pngPath: png,
            size,
          })
        : await invoke<ApplyResult>("texture_apply_composed", {
            root: gamePath,
            tank: tank.path,
            slots: [...selected],
            pngPath: png,
            size,
            effect: mode,
            strength: strength / 100,
            centerX: centerX / 100,
            centerY: centerY / 100,
            scale: scale / 100,
          });
      const names = result.applied.map((item) => item.rel_path.split("/").pop() ?? item.rel_path);
      onStatus(`已替换 ${result.applied.length} 个贴图：${names.join("、")}`);
      const current = tankRef.current;
      if (current && current.path === appliedTankPath) {
        await refreshTank(current, ++tankRequest.current);
      }
      await refreshBackups();
    } catch (error) {
      onStatus(`替换失败：${String(error)}`);
    } finally {
      setBusy(false);
    }
  };

  const restore = async (relPath: string, backupRel: string, stamp: number) => {
    if (busy || !gamePath || !confirm(`从备份还原 ${relPath}？\n备份时间：${formatStamp(stamp)}`)) return;
    setBusy(true);
    try {
      const backupName = await invoke<string>("texture_restore", { root: gamePath, relPath, backupRel });
      onStatus(`已从备份恢复 ${relPath}：${backupName}`);
      const current = tankRef.current;
      if (current) await refreshTank(current, ++tankRequest.current);
      await refreshBackups();
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  };

  const filtered = useMemo(() => {
    // 归一化搜索：去掉空格、连字符、下划线等分隔符，再做双向包含。
    // 这样 "WZ110" 能命中游戏里的 "110"（玩家常用叫法带前缀），"110" 也能命中 "Ch11_110" 路径。
    const normalize = (value: string) => value.toLowerCase().replace(/[^a-z0-9]/g, "");
    const query = normalize(filter);
    if (!query) return tanks;
    return tanks.filter((item) => {
      const name = normalize(item.name);
      return name.includes(query) || query.includes(name) || normalize(`${item.nation} ${item.path}`).includes(query);
    });
  }, [filter, tanks]);
  const advancedSelected = [...selected].some((slot) => ADVANCED_SLOTS.has(slot));

  return (
    <div className="tool-host">
      <div className="tool-view">
        <header>
          <div>
            <h2>贴图工坊</h2>
            <p>导入一张图片，替换坦克贴图并直接写入游戏目录（原文件自动备份）。
              日常使用请只勾选「漫反射」（低画质）和/或「PBR 基色」（高画质）；法线、粗糙度、遮罩、杂项与迷彩需要专用贴图。</p>
          </div>
        </header>

        {!gamePath && <p className="muted">请先打开游戏安装目录。</p>}
        {gamePath && running && <p className="warning-banner">《坦克世界闪击战》正在运行。请先关闭游戏再替换贴图。</p>}

        {gamePath && (
          <section className="settings-section">
            <div className="settings-heading">
              <div><h3>选择坦克</h3><p>只列出带漫反射贴图的坦克（{tanks.length} 辆）。</p></div>
            </div>
            <input className="tool-search" value={filter} disabled={busy} onChange={(event) => setFilter(event.currentTarget.value)} placeholder="搜索坦克名、国家或路径…" />
            <div className="tank-grid">
              {filtered.map((item) => (
                <button key={item.path} disabled={busy} className={tank?.path === item.path ? "tank-btn active" : "tank-btn"} onClick={() => void selectTank(item)}>
                  <strong>{item.name}</strong>
                  <small>{item.nation}</small>
                </button>
              ))}
            </div>
            {filtered.length === 0 && <p className="muted">没有匹配的坦克。</p>}
          </section>
        )}

        {tank && (
          <section className="settings-section">
            <div className="settings-heading">
              <div><h3>{tank.name} 的贴图</h3><p>{tank.path}</p></div>
            </div>
            <div className="texture-slots">
              {slots.map((slot) => (
                <label key={slot.slot} className={`texture-slot${ADVANCED_SLOTS.has(slot.slot) ? " advanced" : ""}`}>
                  {previews[slot.rel_path] ? <img className="texture-thumb" src={`data:image/png;base64,${previews[slot.rel_path]}`} alt="" /> : <div className="texture-thumb" />}
                  <div className="texture-slot-info">
                    <span><input type="checkbox" checked={selected.has(slot.slot)} disabled={busy} onChange={() => toggleSlot(slot.slot)} /> {slot.label}{ADVANCED_SLOTS.has(slot.slot) && <em className="advanced-tag">需专用贴图</em>}</span>
                    <small>{slot.width} × {slot.height} · {slot.mips} 级 mip · {slot.format} · {formatBytes(slot.size)}</small>
                    {slot.modified && <small className="modified-note">已替换过</small>}
                  </div>
                </label>
              ))}
            </div>
            {advancedSelected && <p className="warning-banner">已选择高级槽位：法线、粗糙度、遮罩、杂项与迷彩需要专用贴图，直接套用普通图片会破坏光照或材质参数。</p>}
            <div className="settings-grid">
              <label>要替换的图片<button className="ghost" disabled={busy} onClick={() => void pickPng()}>{png ? png.split(/[\\/]/).pop() : "选择图片…"}</button><span className="muted">PNG / JPG，或拖入窗口</span></label>
              <label>输出尺寸
                <select value={sizeMode} disabled={busy} onChange={(event) => setSizeMode(event.currentTarget.value)}>
                  {SIZE_OPTIONS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
                </select>
              </label>
              <label>合成效果
                <select value={mode} disabled={busy} onChange={(event) => setMode(event.currentTarget.value)}>
                  {EFFECT_OPTIONS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
                </select>
              </label>
              {mode !== "direct" && (
                <label>融合强度 {strength}%
                  <input type="range" min={0} max={100} disabled={busy} value={strength} onChange={(event) => setStrength(Number(event.currentTarget.value))} />
                </label>
              )}
              {mode === "decal" && (
                <>
                  <label>水平位置 {centerX}%
                    <input type="range" min={0} max={100} disabled={busy} value={centerX} onChange={(event) => setCenterX(Number(event.currentTarget.value))} />
                  </label>
                  <label>垂直位置 {centerY}%
                    <input type="range" min={0} max={100} disabled={busy} value={centerY} onChange={(event) => setCenterY(Number(event.currentTarget.value))} />
                  </label>
                  <label>贴花大小 {scale}%
                    <input type="range" min={10} max={100} disabled={busy} value={scale} onChange={(event) => setScale(Number(event.currentTarget.value))} />
                  </label>
                </>
              )}
              <label>模板
                <button className="ghost" disabled={busy || slots.length === 0} onClick={() => void exportTemplate()}>导出当前贴图 PNG…</button>
              </label>
              {mode !== "direct" && (
                <label>合成结果
                  <button className="ghost" disabled={busy || !png} onClick={() => void exportComposed()}>导出合成 PNG…</button>
                </label>
              )}
            </div>
            {mode !== "direct" && <p className="muted">{EFFECT_HINTS[mode]}</p>}
            {mode !== "direct" && composedPreview && (
              <div className="composed-preview">
                <img src={`data:image/png;base64,${composedPreview}`} alt="合成预览" />
                <small>{previewBusy ? "生成预览中…" : "合成预览（512 × 512，仅首个选中槽位的近似效果）"}</small>
              </div>
            )}
            <div className="button-pair">
              <button className="primary" disabled={busy || !png || selected.size === 0} onClick={() => void apply()}>{busy ? "处理中…" : mode === "direct" ? "应用替换" : "合成并应用"}</button>
            </div>
          </section>
        )}

        {gamePath && (
          <section className="settings-section">
            <div className="settings-heading">
              <div><h3>贴图备份</h3><p>每次替换前都会备份原文件。每个文件保留最早的原版备份和最近若干份备份，可恢复任意一份。</p></div>
              <div className="dialog-actions">
                <button className="ghost" disabled={busy} onClick={() => void pruneBackups()}>清理旧备份</button>
                <button className="ghost" disabled={busy} onClick={() => void refreshBackups()}>刷新</button>
              </div>
            </div>
            {backups.length === 0 ? <p className="muted">暂无备份。</p> : (
              <div className="backup-list">
                {backups.map((item) => (
                  <div key={item.backup_rel}>
                    <span className="backup-meta"><code>{item.rel_path}</code><small>{formatStamp(item.stamp)} · {formatBytes(item.size)}</small></span>
                    <button className="ghost" disabled={busy} onClick={() => void restore(item.rel_path, item.backup_rel, item.stamp)}>恢复此备份</button>
                  </div>
                ))}
              </div>
            )}
          </section>
        )}
      </div>
    </div>
  );
}

export default TextureView;
