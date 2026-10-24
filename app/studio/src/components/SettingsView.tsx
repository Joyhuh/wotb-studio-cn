import type { PresenceStatus } from "../presence";

interface SettingsViewProps {
  gamePath: string | null;
  presenceEnabled: boolean;
  presenceStatus: PresenceStatus;
  presenceBusy: boolean;
  onPresenceChange: (enabled: boolean) => void;
}

const stateLabel: Record<PresenceStatus["state"], string> = {
  disabled: "已禁用",
  connecting: "连接中",
  connected: "已连接",
  disconnected: "已断开",
};

function SettingsView({ gamePath, presenceEnabled, presenceStatus, presenceBusy, onPresenceChange }: SettingsViewProps) {
  return (
    <div className="tool-host">
      <div className="tool-view">
        <header><div><h2>工作室设置</h2><p>应用集成与安装信息。</p></div></header>

        <section className="settings-section">
          <div className="settings-heading">
            <div><h3>Discord Rich Presence</h3><p>可选：在 Discord 中显示 DAVA Resource Studio 的通用活动状态。</p></div>
            <span className={`presence-pill ${presenceStatus.state}`}>{stateLabel[presenceStatus.state]}</span>
          </div>
          <label className="toggle-setting">
            <span><strong>向 Discord 分享活动</strong><small>默认关闭。不会分享文件名、路径、符号、游戏安装信息、链接或会话时长。</small></span>
            <input
              type="checkbox"
              checked={presenceEnabled}
              disabled={presenceBusy}
              onChange={(event) => onPresenceChange(event.currentTarget.checked)}
            />
          </label>
          {presenceStatus.message && <p className="presence-message">{presenceStatus.message}</p>}
          <p className="privacy-note">可见性还取决于你的 Discord 活动隐私设置。Rich Presence 需要 Discord 桌面端在运行。</p>
        </section>

        <section className="settings-section">
          <h3>路径</h3>
          <p><strong>游戏：</strong> {gamePath ?? "未选择"}</p>
          <p><strong>运行时：</strong> 在 画质 → 运行时路径 中配置。</p>
        </section>
      </div>
    </div>
  );
}

export default SettingsView;
