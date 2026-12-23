import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";

interface VoiceBankDto {
  lang: string;
  label: string;
  size: number;
}

interface CraftSlotDto {
  index: number;
  id: number;
  size: number;
  duration_ms: number;
}

interface Edit {
  kind: "lang" | "wem";
  source: string;
  label: string;
}

interface VoiceCraftViewProps {
  gamePath: string | null;
  running: boolean;
  onStatus: (message: string) => void;
}

const NOTES_KEY = "dava-resource-studio.craft-notes.v1";

function loadNotes(): Record<string, string> {
  try {
    const raw = JSON.parse(localStorage.getItem(NOTES_KEY) ?? "{}") as Record<string, string>;
    return raw && typeof raw === "object" ? raw : {};
  } catch {
    return {};
  }
}

function formatBytes(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function formatDuration(ms: number) {
  if (ms < 1000) return `${ms} ms`;
  return `${(ms / 1000).toFixed(1)} 秒`;
}

function VoiceCraftView({ gamePath, running, onStatus }: VoiceCraftViewProps) {
  const [banks, setBanks] = useState<VoiceBankDto[]>([]);
  const [templateLang, setTemplateLang] = useState("cn");
  const [slots, setSlots] = useState<CraftSlotDto[]>([]);
  const [edits, setEdits] = useState<Record<number, Edit>>({});
  const [notes, setNotes] = useState<Record<string, string>>(loadNotes);
  const [busy, setBusy] = useState(false);
  const [slotsLoading, setSlotsLoading] = useState(false);
  const slotRequest = useRef(0);

  const noteKey = (index: number) => `${templateLang}:${index}`;

  const setNote = (index: number, value: string) => {
    setNotes((current) => {
      const next = { ...current, [noteKey(index)]: value };
      if (!value.trim()) delete next[noteKey(index)];
      try {
        localStorage.setItem(NOTES_KEY, JSON.stringify(next));
      } catch {
        /* 忽略存储失败 */
      }
      return next;
    });
  };

  useEffect(() => {
    if (!gamePath) {
      setBanks([]);
      return;
    }
    void (async () => {
      try {
        const list = await invoke<VoiceBankDto[]>("voice_list", { root: gamePath });
        setBanks(list);
        setTemplateLang((current) => {
          if (list.some((bank) => bank.lang === current)) return current;
          return list.some((bank) => bank.lang === "cn") ? "cn" : list[0]?.lang ?? "cn";
        });
      } catch (error) {
        onStatus(String(error));
      }
    })();
  }, [gamePath, onStatus]);

  const loadSlots = useCallback(
    async (lang: string) => {
      if (!gamePath) {
        setSlots([]);
        setSlotsLoading(false);
        return;
      }
      const token = ++slotRequest.current;
      setSlotsLoading(true);
      try {
        const list = await invoke<CraftSlotDto[]>("voice_craft_slots", { root: gamePath, lang });
        if (token === slotRequest.current) setSlots(list);
      } catch (error) {
        if (token !== slotRequest.current) return;
        onStatus(String(error));
        setSlots([]);
      } finally {
        if (token === slotRequest.current) setSlotsLoading(false);
      }
    },
    [gamePath, onStatus],
  );

  useEffect(() => {
    setEdits({});
    setSlots([]);
    void loadSlots(templateLang);
    return () => { slotRequest.current += 1; };
  }, [templateLang, loadSlots]);

  const changeTemplate = (lang: string) => {
    if (busy || slotsLoading) return;
    if (Object.keys(edits).length > 0 && !window.confirm("切换基础语音会清空当前的自定义修改，继续？")) return;
    setTemplateLang(lang);
  };

  const setEdit = (index: number, edit: Edit) => { if (!busy) setEdits((current) => ({ ...current, [index]: edit })); };

  const clearEdit = (index: number) =>
    { if (busy) return; setEdits((current) => {
      const next = { ...current };
      delete next[index];
      return next;
    }); };

  const borrow = (index: number, sourceLang: string) => {
    if (!sourceLang) return;
    const label = banks.find((bank) => bank.lang === sourceLang)?.label ?? sourceLang;
    setEdit(index, { kind: "lang", source: sourceLang, label });
  };

  const importWem = async (index: number) => {
    if (busy) return;
    const file = await open({ multiple: false, filters: [{ name: "Wwise 编码媒体", extensions: ["wem"] }] });
    if (!file || Array.isArray(file)) return;
    const name = file.split(/[\\/]/).pop() ?? file;
    setEdit(index, { kind: "wem", source: file, label: name });
  };

  /// 导出这一条的原始音频（.wem），用来试听确认序号对应的台词。
  const exportMedia = async (index: number) => {
    if (!gamePath || busy) {
      onStatus("请先打开游戏安装目录。");
      return;
    }
    const out = await save({
      defaultPath: `crew_${String(index + 1).padStart(3, "0")}.wem`,
      filters: [{ name: "Wwise 媒体", extensions: ["wem"] }],
    });
    if (!out) return;
    try {
      const bytes = await invoke<number>("voice_craft_export_media", {
        root: gamePath,
        lang: templateLang,
        index,
        outPath: out,
      });
      onStatus(`已导出 #${index + 1} 的参考音频（${formatBytes(bytes)}），可以用 Wwise 打开试听。`);
    } catch (error) {
      onStatus(String(error));
    }
  };

  /// 批量导入：文件名里的数字按序号匹配（优先 1-based，其次 0-based）。
  const importBatch = async () => {
    if (!gamePath || busy || slotsLoading) {
      onStatus("请先打开游戏安装目录。");
      return;
    }
    if (slots.length === 0) {
      onStatus("请先选择基础语音包。");
      return;
    }
    const picked = await open({ multiple: true, filters: [{ name: "Wwise 编码媒体", extensions: ["wem"] }] });
    if (!picked) return;
    const list = Array.isArray(picked) ? picked : [picked];
    const next = { ...edits };
    let matched = 0;
    let skipped = 0;
    for (const file of list) {
      const name = file.split(/[\\/]/).pop() ?? "";
      const digits = name.match(/(\d+)/);
      if (!digits) {
        skipped += 1;
        continue;
      }
      const value = Number(digits[1]);
      let target = -1;
      if (value >= 1 && value <= slots.length) target = value - 1;
      else if (value >= 0 && value < slots.length) target = value;
      if (target < 0) {
        skipped += 1;
        continue;
      }
      next[target] = { kind: "wem", source: file, label: name };
      matched += 1;
    }
    setEdits(next);
    onStatus(`批量导入完成：匹配 ${matched} 个，跳过 ${skipped} 个（文件名需包含 1–${slots.length} 的序号）。`);
  };

  const editList = useMemo(
    () =>
      Object.entries(edits)
        .map(([key, edit]) => ({ index: Number(key), kind: edit.kind, source: edit.source }))
        .sort((a, b) => a.index - b.index),
    [edits],
  );

  const exportBank = async () => {
    if (!gamePath || busy) {
      onStatus("请先打开游戏安装目录。");
      return;
    }
    const out = await save({ defaultPath: "voiceover_crew.bnk", filters: [{ name: "Wwise 语音包", extensions: ["bnk"] }] });
    if (!out) return;
    setBusy(true);
    try {
      onStatus(await invoke<string>("voice_craft_build", { root: gamePath, lang: templateLang, edits: editList, outPath: out }));
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  };

  const install = async () => {
    if (!gamePath || busy || slotsLoading) {
      onStatus("请先打开游戏安装目录。");
      return;
    }
    if (editList.length === 0) {
      onStatus("还没有任何修改，先替换几条语音再安装。");
      return;
    }
    const label = banks.find((bank) => bank.lang === templateLang)?.label ?? templateLang;
    if (!window.confirm(`把 ${editList.length} 条自定义语音安装到${label}（${templateLang}）？原文件会自动备份。`)) return;
    setBusy(true);
    try {
      onStatus(await invoke<string>("voice_craft_install", { root: gamePath, lang: templateLang, edits: editList }));
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  };

  const modifiedCount = editList.length;

  return (
    <div className="tool-view craft-view">
      <header>
        <div>
          <h2>语音包制作</h2>
          <p className="muted">
            挑一个基础语音包作为模板，把任意一条替换成其他语言的语音或外部 .wem 媒体，最后导出或直接安装。游戏按界面语言加载语音，安装前请关闭游戏。
            <br />
            同序号在不同语言里是同一句台词；不确定某序号对应哪句时，点「导出参考」导出原声（.wem），用 Wwise 打开试听即可确认，再填进「台词备注」方便以后对照。
          </p>
        </div>
        <div className="craft-actions">
          <label>
            基础语音（模板）
            <select value={templateLang} disabled={busy || slotsLoading} onChange={(event) => changeTemplate(event.target.value)}>
              {banks.map((bank) => (
                <option key={bank.lang} value={bank.lang}>{bank.label}（{bank.lang}）</option>
              ))}
            </select>
          </label>
          <span className={modifiedCount > 0 ? "craft-count dirty" : "craft-count"}>已修改 {modifiedCount} / {slots.length}</span>
        </div>
      </header>

      {!gamePath && <p className="muted">请先打开游戏安装目录。</p>}
      {running && <p className="warning-banner">游戏正在运行，安装功能会被拦截，请先关闭游戏。</p>}
      {slotsLoading && <p className="muted">正在读取基础语音包的槽位…</p>}

      {slots.length > 0 && (
        <section>
          <div className="craft-list">
            {slots.map((slot) => {
              const edit = edits[slot.index];
              return (
                <div className={`craft-row${edit ? " edited" : ""}`} key={slot.index}>
                  <span className="craft-no">#{slot.index + 1}</span>
                  <span className="craft-duration">{formatDuration(slot.duration_ms)}</span>
                  <span className="muted">{formatBytes(slot.size)}</span>
                  <input
                    className="craft-note"
                    placeholder="台词备注（如：击穿敌人）"
                    disabled={busy}
                    value={notes[noteKey(slot.index)] ?? ""}
                    onChange={(event) => setNote(slot.index, event.target.value)}
                  />
                  <span className="craft-source">
                    {edit ? (
                      <span className={edit.kind === "lang" ? "craft-tag lang" : "craft-tag wem"}>
                        ← {edit.label}
                      </span>
                    ) : (
                      <span className="muted">原始</span>
                    )}
                  </span>
                  <span className="craft-ops">
                    <button className="ghost" disabled={busy} title="导出原始 .wem 试听，确认这条是哪句台词" onClick={() => void exportMedia(slot.index)}>导出参考</button>
                    <select
                      value=""
                      disabled={busy}
                      title="从其他语音包借用这一条"
                      onChange={(event) => {
                        borrow(slot.index, event.target.value);
                        event.currentTarget.value = "";
                      }}
                    >
                      <option value="">借语音…</option>
                      {banks
                        .filter((bank) => bank.lang !== templateLang)
                        .map((bank) => (
                          <option key={bank.lang} value={bank.lang}>{bank.label}</option>
                        ))}
                    </select>
                    <button className="ghost" disabled={busy} onClick={() => void importWem(slot.index)}>导入 .wem</button>
                    {edit && <button className="ghost" disabled={busy} onClick={() => clearEdit(slot.index)}>清除</button>}
                  </span>
                </div>
              );
            })}
          </div>
        </section>
      )}

      {gamePath && !slotsLoading && slots.length === 0 && <p className="muted">这个语言没有可编辑的语音 bank。</p>}

      <footer className="craft-footer">
        <button className="primary" disabled={!gamePath || busy || slotsLoading || modifiedCount === 0} onClick={() => void install()}>生成并安装</button>
        <button className="ghost" disabled={!gamePath || busy || slotsLoading} onClick={() => void exportBank()}>导出 .bnk 语音包…</button>
        <button className="ghost" disabled={!gamePath || busy || slotsLoading || slots.length === 0} onClick={() => void importBatch()}>批量导入 .wem…</button>
        <span className="muted">批量导入按文件名里的数字匹配序号；导出的完整 bank 可以分享给朋友用「导入 .bnk 语音包」安装。</span>
      </footer>
    </div>
  );
}

export default VoiceCraftView;
