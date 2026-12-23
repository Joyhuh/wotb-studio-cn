import { memo } from "react";

export type HelpViewProps = {
  firstRun: boolean;
  onStart: () => void;
};

type Step = {
  icon: string;
  title: string;
  body: React.ReactNode;
};

const STEPS: Step[] = [
  {
    icon: "📁",
    title: "第一步：打开游戏目录",
    body: (
      <>
        <p>软件会自动查找 Steam 版的《坦克世界闪击战》。如果没找到，点左下角「打开游戏文件夹」，选择游戏安装目录（里面能看到 <code>Data</code> 文件夹的那一层）。</p>
        <p className="help-note">打开一次后就会记住路径，下次启动自动加载，不用重复选。</p>
      </>
    ),
  },
  {
    icon: "🎨",
    title: "第二步：给坦克换贴图（贴图工坊）",
    body: (
      <ol>
        <li>侧栏点「贴图工坊」，搜索坦克名（例如 <code>110</code>、<code>T110E4</code>），点选一辆。</li>
        <li>勾选要替换的槽位：<b>低画质</b>用「漫反射（主贴图）」，<b>高画质</b>用「PBR 基色」；想全画质都生效就两个都勾。</li>
        <li>点「选择图片…」导入你的图（PNG/JPG 都行）。</li>
        <li>选输出尺寸：「原始尺寸」保持槽位原本的宽高；1024 / 2048 / 4096 会把结果缩放为对应的正方形尺寸，尺寸越大越清晰、文件也越大。</li>
        <li>选合成效果（也可以不选，直接原图直贴）：</li>
      </ol>
    ),
  },
  {
    icon: "✨",
    title: "四种合成效果怎么选",
    body: (
      <ul>
        <li><b>原图直贴</b>：整张图直接铺满贴图。坦克的贴图是多块零件拼起来的，适合抽象底纹，图案会被切碎。</li>
        <li><b>色彩主题</b>：只把图片的整体色调迁移到坦克上，保留金属质感，最不容易翻车。</li>
        <li><b>底纹叠加</b>：按融合强度把图片叠在贴图上（会按图片自身的透明度混合），适合做布料/花纹这类纹理。</li>
        <li><b>中央贴花</b>：把图贴在中心区域、边缘自然羽化，适合徽章、图案、文字。可以调水平位置、垂直位置和贴花大小。</li>
      </ul>
    ),
  },
  {
    icon: "💾",
    title: "第三步：应用与撤销",
    body: (
      <>
        <p>调好效果后点「合成并应用」，原文件会<b>自动备份</b>为 <code>*.dvpl.bak_时间戳</code>，然后写入游戏。</p>
        <p>想撤销就在「贴图备份」区域选择一份备份恢复；每行对应一份历史备份，“恢复原版”会取最早的一份，恢复前会先备份当前文件。</p>
        <p className="help-warn">游戏运行中会拒绝写入，请先关闭游戏再应用。</p>
      </>
    ),
  },
  {
    icon: "🔊",
    title: "换乘员语音（语音包）",
    body: (
      <ol>
        <li>侧栏点「语音包」，目标语言选游戏界面语言（默认中文）。</li>
        <li>在列表里找到想要的语言（例如英语），点「用此语音替换中文」，原语音会自动备份。</li>
        <li>也可以导入自己的 <code>.bnk</code> 语音包（需 Wwise 版本 135，报错会提示）。</li>
        <li>随时可以在备份列表里一键恢复。</li>
      </ol>
    ),
  },
  {
    icon: "🎙",
    title: "生成自己的语音（语音生成）",
    body: (
      <ol>
        <li>在本机或局域网启动 GPT-SoVITS 服务，把地址填进「语音生成」页（默认 <code>http://127.0.0.1:9880</code>）。</li>
        <li>选一段参考音频（用来克隆音色），输入台词，点「生成语音」，可以试听、裁剪、归一化。</li>
        <li>生成的音频要进游戏，需要先用 Wwise 免费版转成 <code>.wem</code>，再到「语音制作」里导入。</li>
      </ol>
    ),
  },
  {
    icon: "📝",
    title: "直接改配置文件（进阶）",
    body: (
      <>
        <p>「文件」页可以浏览 <code>Data</code> 下所有资源。YAML、XML、material、JSON 可以直接编辑，<code>Ctrl+S</code> 暂存，<code>Ctrl+Shift+S</code> 全部应用。工具栏的「备份」可查看、恢复或清理应用修改前的自动备份。</p>
        <p className="help-note">SC2 模型、DDS/PVR 贴图等二进制文件当前只显示字节数，不提供预览或编辑。</p>
      </>
    ),
  },
  {
    icon: "🛡️",
    title: "安全提示",
    body: (
      <ul>
        <li>写入前会在同目录生成 <code>.bak_</code> 备份；贴图、语音和文件页的「备份」面板都可以选择备份恢复，恢复前会先备份当前版本。</li>
        <li>文件打开后如果被其他程序改动，「全部应用」会取消本次写入并保留暂存。请重新打开文件确认磁盘上的新内容后再修改。</li>
        <li>建议先手动备份一份 <code>Data</code> 目录，再动手改。</li>
        <li>这个工具与 Wargaming / Lesta 官方无关，使用风险自负。</li>
      </ul>
    ),
  },
];

function HelpView({ firstRun, onStart }: HelpViewProps) {
  return (
    <div className="tool-host">
      <div className="tool-view help-view">
        <header className="help-header">
          <div>
            <h3>使用指南</h3>
            <p className="help-sub">从打开游戏目录到改贴图、换语音，几分钟就能上手。贴图、语音包、拆解页面都可以把文件直接拖进窗口。</p>
          </div>
          {firstRun && <span className="help-badge">首次使用</span>}
        </header>
        <div className="help-grid">
          {STEPS.map((step) => (
            <section className="help-card" key={step.title}>
              <div className="help-card-title">
                <span className="help-icon">{step.icon}</span>
                <h4>{step.title}</h4>
              </div>
              <div className="help-card-body">{step.body}</div>
            </section>
          ))}
        </div>
        <footer className="help-actions">
          <button className="primary" onClick={onStart}>{firstRun ? "知道了，开始使用" : "返回文件页"}</button>
          {firstRun && <span className="muted">以后想看这份指南，侧栏「帮助」随时打开。</span>}
        </footer>
      </div>
    </div>
  );
}

export default memo(HelpView);
