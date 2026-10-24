import { memo } from "react";
import type { GameInstall } from "../App";

export type StatusBarProps = {
  gameInstall: GameInstall | null;
  isDirty: boolean;
  status: string;
};

function StatusBar({ gameInstall, isDirty, status }: StatusBarProps) {
  return (
    <footer className="statusbar">
      <div className="status-left">
        <div className="status-text">{status}</div>
        <div className="status-sub">
          {gameInstall ? `${gameInstall.edition} · ${gameInstall.version ?? "未知"}` : "未打开游戏"}
        </div>
      </div>
      <div className="status-right">
        <span className={isDirty ? "status-pill dirty" : "status-pill"}>
          {isDirty ? "未应用" : "已保存"}
        </span>
      </div>
    </footer>
  );
}

export default memo(StatusBar);

