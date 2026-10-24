import { invoke } from "@tauri-apps/api/core";

export default function PlaygroundView({ running, hasChanges, onApply, onRefreshProcess, onStatus }: { running: boolean; hasChanges: boolean; onApply: () => Promise<boolean>; onRefreshProcess: () => Promise<void>; onStatus: (value: string) => void }) {
  const launch = async () => { try { await invoke("game_launch"); onStatus("游戏已启动。"); setTimeout(() => void onRefreshProcess(), 800); } catch (error) { onStatus(`启动失败：${error}`); } };
  const rebuild = async () => { if (!confirm("备份并清空着色器缓存，然后启动游戏？")) return; try { if (hasChanges && !await onApply()) return; await invoke("shader_cache_clear"); await launch(); } catch (error) { onStatus(`重建流程失败：${error}`); } };
  return <div className="tool-view playground"><header><div><h2>着色器实验场</h2><p>应用源码修改、使已编译着色器失效并启动游戏。</p></div><span className={`process-pill ${running ? "running" : ""}`}>{running ? "游戏运行中" : "游戏未运行"}</span></header>
    <div className="workflow-grid"><section><span>1</span><h3>应用资源</h3><p>把所有暂存的着色器与材质修改打包回 Data。</p><button className="primary" disabled={running || !hasChanges} onClick={() => void onApply()}>应用暂存资源</button></section><section><span>2</span><h3>重建着色器缓存</h3><p>将当前缓存移至备份，然后启动游戏重建。</p><button className="primary" disabled={running} onClick={() => void rebuild()}>重建并启动</button></section><section><span>3</span><h3>仅启动</h3><p>启动检测到的游戏程序，不修改资源或缓存。</p><button className="ghost" disabled={running} onClick={() => void launch()}>启动游戏</button></section></div>
    <div className="info-banner"><strong>无法编译</strong><span>私有着色器编译器协议未知，本工具不会假装编译成功。</span></div>
  </div>;
}
