# WOTB Studio CN

《坦克世界闪击战》（World of Tanks Blitz）资源 Mod 制作工具 · 中文增强版

基于 [vorlie/DAVA-Resource-Studio](https://github.com/vorlie/DAVA-Resource-Studio)（GPL-3.0，v0.3.0）修改与扩展。原项目 README 保留在 [README.original.md](README.original.md)，本项目同样以 **GPL-3.0** 授权。

> 非官方工具，与 Wargaming / Lesta 无任何关联。使用第三方资源请遵守游戏服务条款，修改前请自行备份游戏目录。

---

## 功能总览

| 视图 | 功能 |
| --- | --- |
| 文件 | 浏览 / 编辑游戏 `Data` 下的 YAML、XML、material、JSON 资源，Apply 写回 DVPL（自动备份） |
| 贴图工坊 | 扫描全部坦克的 8 类贴图槽位，导入 PNG 生成 DDS / PVR 并写入游戏；4 种智能合成效果；导出贴图模板 |
| 语音包 | 22 种语言的乘员语音包切换、导入 `.bnk`、备份与恢复 |
| 语音制作 | 逐槽位编辑 `voiceover_crew.bnk`（160 条）：借用其他语言语音、导入 `.wem`、导出参考音频、生成并安装 |
| 语音生成 | 桥接 GPT-SoVITS 兼容 TTS 服务：生成 → 试听 → 裁剪 / 归一化 → 导入游戏 |
| 拆解 | 一键批量解包 `.dvpl`（单向拆解，不修改游戏文件），带实时进度 |
| 帮助 | 内置使用教程（首次启动自动显示） |

原版已有的画质调整、Shader Playground、着色器缓存管理、Discord Rich Presence 仍在代码中，侧栏默认隐藏入口。

## 相对上游 v0.3.0 的主要修改

### 缺陷修复

- **DVPL 打包格式修复**：上游压缩输出写 `compress_type = 1`，而对游戏全库 46,157 个 `.dvpl` 的扫描显示压缩文件实际全部是 `type = 2`（32,509 个），`type = 1` 为 0 个。已改为写 `type = 2`，并新增对社区 mod 所用 `type = 4`（分块 LZ4）的解析支持。
- **material 黑屏崩溃**：无 `RenderState` 的 material 会让 `render_state` 序列化为 `null`，前端 `Object.entries(null)` 抛错导致整棵 React 树卸载（全黑窗口）。前后端双重修复。
- **全局 ErrorBoundary**：任何视图渲染出错时显示错误卡片与重试按钮，不再黑屏。
- 非默认 Steam 库支持：解析 `libraryfolders.vdf` 枚举所有库定位游戏目录；记住上次打开的目录。

### 数据安全

- 所有覆盖游戏原文件的写入均为**原子写**（tmp + rename + 读回校验）。
- 写入前自动生成 `.bak_<时间戳>` 备份，UI 内可一键恢复、可清理旧备份（每类保留 N 份）。
- 检测到游戏进程运行时拒绝一切写盘操作。

### 新增能力

- 界面完整汉化；窗口默认 1400×900。
- DDS 解码 / 编码（BC1 / BC1-SRGB / BC2 / BC3 / BC3-SRGB，DX10 头）、PVR3（8bpp 灰度）解码 / 编码 —— 上游"仅只读"的限制在贴图层面已突破。
- Wwise `.bnk` 容器解析（BKHD / DIDX / DATA / HIRC）与媒体级重组。
- 智能合成：直接覆盖 / Reinhard 色彩迁移 / 底纹叠加 / 中央贴花（位置、大小、强度可调，512² 缩略尺度实时预览，约 40 ms）。
- TTS 桥接（GPT-SoVITS HTTP API），含 WAV 解析、裁剪、峰值归一化。
- 支持把文件直接拖入窗口完成导入（贴图 / `.bnk` / `.dvpl`）。
- CSP 已启用（上游为 `null`）；TTS 请求带超时与 200 MB 大小上限。

## DVPL 格式（逆向验证）

```
[data][input_size u32 LE][compressed_size u32 LE][crc32 u32 LE][compress_type u32 LE]["DVPL"]
└─ 文件末尾 20 字节为 footer；crc32 作用于存储区（压缩后）字节
```

| type | 含义 | 游戏库实测数量 |
| --- | --- | --- |
| 0 | 未压缩存储 | 13,638 |
| 2 | 单块 LZ4（裸 block） | 32,509 |
| 4 | 分块 LZ4（社区 mod）：`[u32 块数][每块 24B 表项][块数据]`，256 KB/块 | mod 包中 |
| 1 | **游戏中不存在**（上游误写） | 0 |

## 构建

环境：Windows 10/11 + Node.js 22 + Rust（MSVC 工具链）+ VS Build Tools + WebView2 Runtime。

```bash
npm install
npm run tauri build -- --no-bundle   # 产物: target/release/dava-resource-studio.exe
```

测试：

```bash
cargo test --workspace   # Rust（含 DVPL 打包/解包、bnk 重组、缓存等）
npx vitest run           # 前端（reducer、presence、FileTree、CodeEditor）
```

## 使用须知

- 修改任何文件前先**完全关闭游戏**。
- 贴图：低画质读取 `images/`（漫反射），高画质读取 `images_pbr/`（BC 基色）——要全画质生效请同时勾选两者。
- 迷彩遮罩为 PVR3 私有格式，替换时保留原 CRC 元数据，建议先在测试环境验证。
- 语音：同序号槽位在不同语言中对应同一句台词；不确定时可"导出参考"用 Wwise 试听。
- 所有被替换的文件都会生成 `.bak_*` 备份，可在对应视图恢复。
