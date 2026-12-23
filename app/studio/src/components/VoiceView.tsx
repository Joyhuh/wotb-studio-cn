import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

interface VoiceBankDto {
  lang: string;
  label: string;
  size: number;
  modified: boolean;
  backups: number;
}

interface VoiceBackupDto {
  lang: string;
  label: string;
  file: string;
  size: number;
  stamp: number;
}

interface VoiceViewProps {
  gamePath: string | null;
  running: boolean;
  onStatus: (message: string) => void;
}

function formatBytes(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function VoiceView({ gamePath, running, onStatus }: VoiceViewProps) {
  const [banks, setBanks] = useState<VoiceBankDto[]>([]);
  const [backups, setBackups] = useState<VoiceBackupDto[]>([]);
  const [targetLang, setTargetLang] = useState("cn");
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    if (!gamePath) {
      setBanks([]);
      setBackups([]);
      return;
    }
    try {
      const list = await invoke<VoiceBankDto[]>("voice_list", { root: gamePath });
      setBanks(list);
      setTargetLang((current) => {
        if (list.some((bank) => bank.lang === current)) return current;
        return list.some((bank) => bank.lang === "cn") ? "cn" : list[0]?.lang ?? "cn";
      });
    } catch (error) {
      onStatus(String(error));
    }
    try {
      setBackups(await invoke<VoiceBackupDto[]>("voice_backups", { root: gamePath }));
    } catch (error) {
      onStatus(String(error));
    }
  }, [gamePath, onStatus]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const pruneBackups = async () => {
    if (!gamePath) return;
    if (!window.confirm("清理旧语音备份？每个语言会保留最早的原版备份和最近 2 份备份，其余删除。")) return;
    try {
      const removed = await invoke<number>("voice_backups_prune", { root: gamePath, keep: 3 });
      onStatus(removed > 0 ? `已清理 ${removed} 个旧备份。` : "没有需要清理的旧备份。");
      await refresh();
    } catch (error) {
      onStatus(String(error));
    }
  };

  const switchVoice = async (sourceLang: string) => {
    if (!gamePath || busy) return;
    setBusy(true);
    try {
      onStatus(await invoke<string>("voice_switch", { root: gamePath, targetLang, sourceLang }));
      await refresh();
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  };

  const importFromPath = async (file: string) => {
    if (!gamePath) {
      onStatus("请先打开游戏安装目录。");
      return;
    }
    if (busy) return;
    setBusy(true);
    try {
      onStatus(await invoke<string>("voice_import", { root: gamePath, targetLang, bnkPath: file }));
      await refresh();
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  };

  const importBank = async () => {
    if (!gamePath || busy) return;
    const file = await open({ multiple: false, filters: [{ name: "Wwise 语音包", extensions: ["bnk"] }] });
    if (!file || Array.isArray(file)) return;
    await importFromPath(file);
  };

  // 把 .bnk 直接拖进窗口即可导入到当前目标语言。
  useEffect(() => {
    const onDrop = (event: Event) => {
      const paths = (event as CustomEvent<string[]>).detail ?? [];
      const bnk = paths.find((item) => /\.bnk$/i.test(item));
      if (!bnk) {
        onStatus("请拖入 .bnk 语音包文件。");
        return;
      }
      void importFromPath(bnk);
    };
    window.addEventListener("dava:file-drop", onDrop);
    return () => window.removeEventListener("dava:file-drop", onDrop);
  });

  const restoreOriginal = async (lang: string) => {
    if (!gamePath || busy) return;
    if (!window.confirm(`把 ${lang} 语音恢复为最早备份的原版？当前文件会先备份。`)) return;
    setBusy(true);
    try {
      onStatus(await invoke<string>("voice_restore", { root: gamePath, targetLang: lang }));
      await refresh();
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  };

  const restoreBackup = async (backup: VoiceBackupDto) => {
    if (!gamePath || busy) return;
    if (!window.confirm(`把 ${backup.label}（${backup.lang}）还原为备份 ${backup.file}？当前文件会先备份。`)) return;
    setBusy(true);
    try {
      onStatus(await invoke<string>("voice_restore_backup", { root: gamePath, targetLang: backup.lang, file: backup.file }));
      await refresh();
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  };

  const targetLabel = banks.find((bank) => bank.lang === targetLang)?.label ?? targetLang;
  const defaultBanks = banks.filter((bank) => !bank.modified);
  const replacedBanks = banks.filter((bank) => bank.modified);

  return (
    <div className="tool-view voice-view">
      <header>
        <div>
          <h2>语音包</h2>
          <p className="muted">游戏按界面语言加载乘员语音。把某个语音包替换到目标语言目录即可更换乘员语音，替换前请关闭游戏。</p>
        </div>
        <div className="voice-actions">
          <label>
            目标语言
            <select value={targetLang} onChange={(event) => setTargetLang(event.target.value)}>
              {banks.map((bank) => (
                <option key={bank.lang} value={bank.lang}>{bank.label}（{bank.lang}）</option>
              ))}
            </select>
          </label>
          <button onClick={() => void importBank()} disabled={!gamePath || busy}>导入 .bnk 语音包</button>
          <span className="muted">也可以把 .bnk 拖进窗口</span>
        </div>
      </header>

      {!gamePath && <p className="muted">请先打开游戏安装目录。</p>}
      {running && <p className="warning-banner">游戏正在运行，请先关闭游戏再替换语音。</p>}
      {gamePath && banks.length === 0 && <p className="muted">未找到语音 bank（Data/WwiseSound/&lt;语言&gt;/voiceover_crew.bnk.dvpl）。</p>}

      {banks.length > 0 && (
        <section>
          <h3>
            游戏自带语音包
            <span className="voice-summary">
              {defaultBanks.length} 个{replacedBanks.length > 0 ? ` · 已替换 ${replacedBanks.length} 个` : ""}
            </span>
          </h3>
          <div className="voice-list">
            {defaultBanks.map((bank) => (
              <div className={`voice-row${bank.lang === targetLang ? " active" : ""}`} key={bank.lang}>
                <span className="voice-name">{bank.label}（{bank.lang}）</span>
                <span className="muted">{formatBytes(bank.size)}</span>
                {bank.lang === targetLang && <span className="voice-tag">目标语言</span>}
                <button
                  className="ghost"
                  disabled={busy || bank.lang === targetLang}
                  onClick={() => void switchVoice(bank.lang)}
                >用此语音替换{targetLabel}</button>
              </div>
            ))}
            {defaultBanks.length === 0 && <p className="muted voice-empty">所有语言都已被替换或导入过。</p>}
          </div>
        </section>
      )}

      {replacedBanks.length > 0 && (
        <section>
          <h3>
            已替换 / 导入的语音
            <span className="voice-summary">{replacedBanks.length} 个</span>
          </h3>
          <div className="voice-list">
            {replacedBanks.map((bank) => (
              <div className={`voice-row modified${bank.lang === targetLang ? " active" : ""}`} key={bank.lang}>
                <span className="voice-name">{bank.label}（{bank.lang}）</span>
                <span className="muted">{formatBytes(bank.size)}</span>
                {bank.lang === targetLang && <span className="voice-tag">目标语言</span>}
                <span className="voice-tag modified">已替换</span>
                <button className="ghost" disabled={busy} onClick={() => void restoreOriginal(bank.lang)}>恢复原版</button>
              </div>
            ))}
          </div>
        </section>
      )}

      {backups.length > 0 && (
        <section>
          <div className="settings-heading">
            <h3>备份</h3>
            <button className="ghost" onClick={() => void pruneBackups()}>清理旧备份</button>
          </div>
          <div className="voice-list">
            {backups.map((backup) => (
              <div className="voice-row" key={`${backup.lang}:${backup.file}`}>
                <span className="voice-name">{backup.label}（{backup.lang}）</span>
                <span className="muted">{backup.file} · {formatBytes(backup.size)}</span>
                <button className="ghost" disabled={busy} onClick={() => void restoreBackup(backup)}>恢复此备份</button>
              </div>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}

export default VoiceView;
