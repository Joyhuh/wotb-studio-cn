import { memo } from "react";

/// 高级工具入口（设置 / 画质 / 着色器缓存 / 实验场）当前面向开发者，
/// 普通玩家用不到，默认隐藏；将来需要时改回 true 即可恢复。
const ADVANCED_TOOLS_ENABLED = false;

export type SidebarProps = {
  activeView: "files" | "graphics" | "playground" | "cache" | "settings" | "textures" | "voice" | "voicecraft" | "tts" | "unpack" | "help";
  collapsed: boolean;
  onViewChange: (view: "files" | "graphics" | "playground" | "cache" | "settings" | "textures" | "voice" | "voicecraft" | "tts" | "unpack" | "help") => void;
  onBrowse: () => void;
  onToggle: () => void;
};

function Sidebar({ activeView, collapsed, onViewChange, onBrowse, onToggle }: SidebarProps) {
  return (
    <aside className={`sidebar${collapsed ? " collapsed" : ""}`}>
      <div className="sidebar-header">
        {!collapsed && <div className="app-title">DAVA Resource Studio</div>}
        <button className="icon-btn" onClick={onToggle} title={collapsed ? "展开导航" : "收起导航"}>{collapsed ? "›" : "‹"}</button>
      </div>
      <nav className="sidebar-nav">
        <button className={activeView === "files" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("files")} title="文件"><span>▤</span>{!collapsed && "文件"}</button>
        <button className={activeView === "textures" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("textures")} title="贴图工坊"><span>◫</span>{!collapsed && "贴图工坊"}</button>
        <button className={activeView === "voice" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("voice")} title="语音包"><span>♪</span>{!collapsed && "语音包"}</button>
        <button className={activeView === "voicecraft" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("voicecraft")} title="语音包制作"><span>✎</span>{!collapsed && "语音制作"}</button>
        <button className={activeView === "tts" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("tts")} title="语音生成"><span>🎙</span>{!collapsed && "语音生成"}</button>
        <button className={activeView === "unpack" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("unpack")} title="拆解 DVPL"><span>⇩</span>{!collapsed && "拆解"}</button>
        <button className={activeView === "help" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("help")} title="使用指南"><span>?</span>{!collapsed && "帮助"}</button>
        {ADVANCED_TOOLS_ENABLED && (
          <>
            <button className={activeView === "settings" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("settings")} title="设置"><span>⚙</span>{!collapsed && "设置"}</button>
            <button className={activeView === "graphics" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("graphics")} title="画质"><span>◈</span>{!collapsed && "画质"}</button>
            <button className={activeView === "playground" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("playground")} title="着色器实验场"><span>▶</span>{!collapsed && "实验场"}</button>
            <button className={activeView === "cache" ? "nav-btn active" : "nav-btn"} onClick={() => onViewChange("cache")} title="着色器缓存"><span>▦</span>{!collapsed && "着色器缓存"}</button>
          </>
        )}
      </nav>
      <div className="sidebar-actions"><button className="primary" onClick={onBrowse} title="打开游戏文件夹">{collapsed ? "+" : "打开游戏文件夹"}</button></div>
      {!collapsed && <div className="sidebar-footer">Data 工作区</div>}
    </aside>
  );
}

export default memo(Sidebar);
