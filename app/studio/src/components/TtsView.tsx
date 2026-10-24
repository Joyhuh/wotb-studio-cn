import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { appLocalDataDir, join } from "@tauri-apps/api/path";

type WavInfo = {
  sample_rate: number;
  channels: number;
  bits: number;
  duration_ms: number;
  bytes: number;
};

const SETTINGS_KEY = "dava-resource-studio.tts.v1";
const DEFAULT_SERVICE = "http://127.0.0.1:9880";

const LANGS: { value: string; label: string }[] = [
  { value: "zh", label: "中文" },
  { value: "en", label: "英语" },
  { value: "ja", label: "日语" },
];

function readSettings(): { serviceUrl: string; refText: string } {
  try {
    const raw = localStorage.getItem(SETTINGS_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as { serviceUrl?: string; refText?: string };
      return {
        serviceUrl: parsed.serviceUrl ?? DEFAULT_SERVICE,
        refText: parsed.refText ?? "",
      };
    }
  } catch {
    // ignore
  }
  return { serviceUrl: DEFAULT_SERVICE, refText: "" };
}

function formatMs(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000));
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}

export default function TtsView({
  gamePath,
  running,
  onStatus,
}: {
  gamePath: string | null;
  running: boolean;
  onStatus: (message: string) => void;
}) {
  const initial = useMemo(readSettings, []);
  const [serviceUrl, setServiceUrl] = useState(initial.serviceUrl);
  const [refText, setRefText] = useState(initial.refText);
  const [refAudio, setRefAudio] = useState<string | null>(null);
  const [text, setText] = useState("");
  const [lang, setLang] = useState("zh");
  const [wavPath, setWavPath] = useState<string | null>(null);
  const [wavInfo, setWavInfo] = useState<WavInfo | null>(null);
  const [previewUrl, setPreviewUrl] = useState<string | null>(null);
  const [trimStart, setTrimStart] = useState(0);
  const [trimEnd, setTrimEnd] = useState(0);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    localStorage.setItem(SETTINGS_KEY, JSON.stringify({ serviceUrl, refText }));
  }, [serviceUrl, refText]);

  const maxMs = wavInfo?.duration_ms ?? 0;

  async function loadWav(path: string) {
    const info = await invoke<WavInfo>("wav_info", { path });
    const url = await invoke<string>("wav_preview", { path });
    setWavPath(path);
    setWavInfo(info);
    setPreviewUrl(url);
    setTrimStart(0);
    setTrimEnd(info.duration_ms);
  }

  async function pickRefAudio() {
    const picked = await open({
      multiple: false,
      filters: [{ name: "音频", extensions: ["wav", "mp3", "flac", "ogg", "m4a"] }],
    });
    if (typeof picked === "string") {
      setRefAudio(picked);
    }
  }

  async function pickRefAudioFromDrop(path: string) {
    setRefAudio(path);
  }

  useEffect(() => {
    const handler = (event: Event) => {
      const paths = (event as CustomEvent<string[]>).detail ?? [];
      const audio = paths.find((p) => /\.(wav|mp3|flac|ogg|m4a)$/i.test(p));
      if (audio) {
        void pickRefAudioFromDrop(audio);
      }
    };
    window.addEventListener("dava:file-drop", handler);
    return () => window.removeEventListener("dava:file-drop", handler);
  }, []);

  async function generate() {
    if (running) {
      onStatus("游戏正在运行，请先关闭游戏再导入语音包。");
      return;
    }
    if (!refAudio) {
      onStatus("请先选择参考音频（用来克隆音色）。");
      return;
    }
    if (!text.trim()) {
      onStatus("请先输入要合成的台词。");
      return;
    }
    setBusy(true);
    try {
      const dir = await appLocalDataDir();
      const file = await join(dir, `voice_${Date.now()}.wav`);
      const path = await invoke<string>("tts_generate", {
        serviceUrl,
        text,
        refAudio,
        refText,
        lang,
        outPath: file,
      });
      await loadWav(path);
      onStatus("语音生成完成，可以试听、裁剪或归一化。");
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  }

  async function trim() {
    if (!wavPath) return;
    if (trimEnd <= trimStart) {
      onStatus("裁剪结束时间必须大于开始时间。");
      return;
    }
    const out = await save({
      defaultPath: wavPath.replace(/\.wav$/i, "_trim.wav"),
      filters: [{ name: "WAV", extensions: ["wav"] }],
    });
    if (!out) return;
    setBusy(true);
    try {
      const path = await invoke<string>("wav_trim", {
        path: wavPath,
        startMs: trimStart,
        endMs: trimEnd,
        outPath: out,
      });
      await loadWav(path);
      onStatus("已裁剪并另存，原始文件保持不变。");
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  }

  async function normalize() {
    if (!wavPath) return;
    const out = await save({
      defaultPath: wavPath.replace(/\.wav$/i, "_norm.wav"),
      filters: [{ name: "WAV", extensions: ["wav"] }],
    });
    if (!out) return;
    setBusy(true);
    try {
      const path = await invoke<string>("wav_normalize", {
        path: wavPath,
        targetDb: -3,
        outPath: out,
      });
      await loadWav(path);
      onStatus("已归一化到 -3 dB 并另存。");
    } catch (error) {
      onStatus(String(error));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="tts-view">
      <div className="tts-header">
        <div>
          <h2>语音生成</h2>
          <p className="tts-sub">
            用本机或局域网里的 GPT-SoVITS 服务克隆音色并生成台词音频。音频要进游戏，需要先转成
            <code>.wem</code>（Wwise 免费版），再到「语音制作」里导入。
          </p>
        </div>
      </div>

      <div className="tts-grid">
        <section className="tts-card">
          <h3>1. 语音服务</h3>
          <label className="tts-label">
            服务地址
            <input
              value={serviceUrl}
              onChange={(event) => setServiceUrl(event.target.value)}
              placeholder={DEFAULT_SERVICE}
              spellCheck={false}
            />
          </label>
          <p className="tts-hint">
            默认适配 GPT-SoVITS 的 <code>/tts</code> 接口（例：<code>{DEFAULT_SERVICE}</code>）。
          </p>
          <label className="tts-label">
            参考音频（克隆音色）
            <div className="tts-picker">
              <button className="tts-btn" onClick={() => void pickRefAudio()}>
                选择音频…
              </button>
              <span className="tts-path" title={refAudio ?? ""}>
                {refAudio ?? "尚未选择（也可以把文件拖进窗口）"}
              </span>
            </div>
          </label>
          <label className="tts-label">
            参考音频的文本（可选，越准越像）
            <textarea
              rows={2}
              value={refText}
              onChange={(event) => setRefText(event.target.value)}
              placeholder="参考音频里说的一句话"
            />
          </label>
        </section>

        <section className="tts-card">
          <h3>2. 合成台词</h3>
          <label className="tts-label">
            台词文本
            <textarea
              rows={5}
              value={text}
              onChange={(event) => setText(event.target.value)}
              placeholder="例如：装填完毕，准备开火！"
            />
          </label>
          <label className="tts-label">
            语言
            <select value={lang} onChange={(event) => setLang(event.target.value)}>
              {LANGS.map((item) => (
                <option key={item.value} value={item.value}>
                  {item.label}
                </option>
              ))}
            </select>
          </label>
          <button className="tts-btn primary" disabled={busy} onClick={() => void generate()}>
            {busy ? "生成中…" : "生成语音"}
          </button>
          {running && <p className="tts-warn">游戏正在运行，生成后仍可试听，但导入前请先关闭游戏。</p>}
        </section>
      </div>

      <section className="tts-card">
        <h3>3. 试听与处理</h3>
        {wavPath && wavInfo ? (
          <>
            {previewUrl && <audio className="tts-audio" controls src={previewUrl} />}
            <p className="tts-hint">
              {wavInfo.sample_rate} Hz · {wavInfo.channels === 1 ? "单声道" : `${wavInfo.channels} 声道`} ·{" "}
              {wavInfo.bits} bit · {formatMs(wavInfo.duration_ms)} · {(wavInfo.bytes / 1024).toFixed(1)} KB
            </p>
            <div className="tts-trim">
              <label>
                起点 {formatMs(trimStart)}
                <input
                  type="range"
                  min={0}
                  max={maxMs}
                  step={50}
                  value={trimStart}
                  onChange={(event) => setTrimStart(Math.min(Number(event.target.value), trimEnd))}
                />
              </label>
              <label>
                终点 {formatMs(trimEnd)}
                <input
                  type="range"
                  min={0}
                  max={maxMs}
                  step={50}
                  value={trimEnd}
                  onChange={(event) => setTrimEnd(Math.max(Number(event.target.value), trimStart))}
                />
              </label>
            </div>
            <div className="tts-actions">
              <button className="tts-btn" disabled={busy} onClick={() => void trim()}>
                裁剪并另存…
              </button>
              <button className="tts-btn" disabled={busy} onClick={() => void normalize()}>
                归一化到 -3 dB…
              </button>
            </div>
            <p className="tts-path" title={wavPath}>
              {wavPath}
            </p>
          </>
        ) : (
          <p className="tts-hint">生成语音后，这里会出现播放器、音频参数、裁剪和归一化工具。</p>
        )}
      </section>

      <section className="tts-card">
        <h3>4. 导入游戏</h3>
        <ol className="tts-steps">
          <li>
            用 Wwise 免费版或社区工具把 <code>.wav</code> 转成 Wwise 的 <code>.wem</code>。
          </li>
          <li>到「语音制作」页选择目标语言，点「导入 .wem」或直接把文件拖进窗口。</li>
          <li>安装前关闭游戏；软件会自动备份原语音包。</li>
        </ol>
        <button className="ghost" onClick={() => void openUrl("https://www.audiokinetic.com/zh/products/wwise/")}>
          打开 Wwise 下载页
        </button>
        {!gamePath && <p className="tts-warn">尚未打开游戏安装目录，导入前请先在左下角打开游戏文件夹。</p>}
      </section>
    </div>
  );
}
