# Lyra

基于 **QQ 音乐桌面端** 的 Windows 双形态桌面歌词 & 超低延迟 K 歌耳返控制台（Tauri 2 · Rust + React）。

> 首次安装后的电脑音频驱动、VB-Cable 与 QQ 音乐完整设置，请直接查看 **[配置指南 SETUP.md](./SETUP.md)**。

## 两种形态

1. **桌面歌词形态（默认启动）**
   - 透明无边框悬浮条，纯本地实时解密 QQ 音乐 `%APPDATA%\Tencent\QQMusic\QQMusicCache\QQMusicLyricNew` 下的 `*_qm.qrc`（逐字扫色）与 `*_qmts.qrc`（双语翻译），智能匹配中日英多歌手歌曲。
   - 琥珀流金双色模式（浅/深色背景自适应、逐字同构纯矢量清晰描边，兼容斜体/手写体与中英空格，零灰雾零错位）；通过 `lyrafont://` 异步协议完全离线加载同级 [fonts/](./fonts/) 目录中的任意 `.ttf / .otf / .woff2 / .woff` 字体（仓库默认附带开源字体 `钉钉进步体.ttf`，放进/删改字体自动热刷新）。
   - 极简纯图标顶部悬浮控制条 + 对称底部状态胶囊，支持 `±0.1s` 偏移、`±2px` 字号微调，**歌词区域内点击鼠标中键最高优先级锁定/解锁穿透**。
   - 支持手动覆盖歌词：将自定义 UTF-8 `.lrc`（及 `.tr.lrc`）放于 `%LOCALAPPDATA%\Lyra\lyrics\歌手 - 歌名.lrc`。

2. **K 歌舞台形态（一键切换 / `Esc` 返回）**
   - **封面直铺沉浸舞台**：专辑封面通过 `lyracover://` 二进制直出并直铺歌词区底层（5px 轻电影景深 + 暗角护眼渐晕 + 随人声呼吸的琥珀光晕），配合居中大号逐字扫色歌词与可收起透明磨砂调音台。
   - 基于 Windows 11 原生 SMTC 事件驱动（`MediaPropertiesChanged` / `PlaybackInfoChanged` / `TimelinePropertiesChanged` / `SessionsChanged` + 低频兜底）与单一原子状态快照（`revision + trackGeneration`），精准同步歌名、歌手、专辑、播放进度、暂停、单曲循环与异步封面；`QQMusicLyricNew` 接入零 CPU 原生目录监听，主歌词即时发布、迟到译文自动补齐。
   - **双模式低延迟 WASAPI 引擎**：
     - **普通模式**：3.3 ms WASAPI 独占采集 + 10 ms 共享 RAW 输出，零配置即用；
     - **双独占极速模式（~9 ms）**：麦克风与耳机 3.33 ms 同晶振锁步独占 + VB-Cable 伴奏桥接线程，在 Rust 内将 QQ 音乐伴奏（含官方伴奏模式）与人声实时混音直出，并支持独立调节人声与伴奏音量；内置防误选 `CABLE Output` 当人声麦与共享回退自动停混防二重声保护，与 Windows 原生「侦听此设备」无感共存。
   - **Rust 硬实时零分配人声 DSP 链**：前置增益 → Butterworth 低切防喷麦 → 320 Hz 去闷 / 185 Hz 温暖 / 4.2 kHz 清亮润色 → 柔和人声压缩 → 6 ms 短预延迟 8-Comb / 4-Allpass 立体声 Freeverb 混响 → 模拟软限幅，可选接入 `nnnoiseless` (RNNoise) 持续 AI 神经网络降噪。
   - 退出 K 歌舞台立即停止采集并释放耳机独占权。

## QQ 音乐本地 QRC 歌词解密步骤与原理

Lyra 沿用原 `QQMusicLyrics` 的**纯本地零联网**方案（实现见 [qrc_crypto.rs](./src-tauri/src/qrc_crypto.rs) 与 [lyrics.rs](./src-tauri/src/lyrics.rs)），不读取 QQ 音乐进程内存、不注入 DLL、不发起任何网络请求，直接实时解密本地缓存：

1. **读取本地缓存目录**：
   - 路径：`%APPDATA%\Tencent\QQMusic\QQMusicCache\QQMusicLyricNew\`
   - 主歌词：`*_qm.qrc`（含逐字时间轴，支持扫字高亮）
   - 译文歌词：`*_qmts.qrc`（自动与主歌词按时间戳对齐合并为双语显示）
   - 首次播放新歌时，后台会短暂重试等待 QQ 音乐写入缓存文件；若 `%LOCALAPPDATA%\Lyra\lyrics\歌手 - 歌名.lrc`（及 `.tr.lrc`）存在自定义 UTF-8 歌词，则优先覆盖使用。
2. **检测原始编码分支**：
   - 限制单文件大小 `≤ 4 MiB`；
   - 若前 2 字节直接满足标准 zlib 头（`raw[0] == 0x78`、`(raw[0] * 256 + raw[1]) % 31 == 0` 且无预设字典位 `(raw[1] & 0x20) == 0`），跳过前两层直接执行 **zlib 解压**；
   - 否则进入以下三步 QRC 解密流水线：
3. **第 1 层 · 256 字节查表异或 + 头部魔数校验**：
   - 校验密文长度满足 `19 <= len <= 0x80000` 且 `(len - 11) % 8 == 0`；
   - 对字节偏移 `pos` 计算索引 `idx = ((pos * pos + 0x1b) & 0xFF)`，与静态表 `LAYER1_TABLE[idx]` 异或；
   - 前 11 字节解出结果必须严格等于 ASCII 魔数 `[offset:0]\n`，随后将剩余载荷 `raw[11..]` 按原位置 `pos = i + 11` 逐字节异或还原。
4. **第 2 层 · 定制 3DES-ECB 解密（8 字节分块、小端序 u32）**：
   - 使用 3 组固定 8 字节密钥生成 16 轮子密钥：
     - `K1 = "!@#)(*$%"`
     - `K2 = "123ZXC!@"`
     - `K3 = "!@#)(NHL"`
   - 对每个 8 字节块按 **EDE 逆序（D-E-D）** 依次执行：`DES_Decrypt(K3) → DES_Encrypt(K2) → DES_Decrypt(K1)`（采用 QQ 音乐定制的 LE-u32 置换表与 8×64 S-Box）。
5. **第 3 层 · zlib 解压与逐字时间轴解析**：
   - 校验 3DES 输出的 `0x78` zlib 头部并执行 Inflate（4 MiB 上限），得到 UTF-8 文本（兼容 UTF-8 BOM）；
   - 提取 XML `LyricContent="..."` 属性时，锚定末尾闭合标签 `/>`（或 `</LyricInfo>`）向前取最后一个匹配引号（免疫 QQ 音乐在演职员表或英文歌词中混入未转义双/单引号导致的截断，如 `Luke "skywalker" Tsui`）；
   - 解码 XML 实体并解析逐字行 `[lineStart,lineDur]词(wordStart,wordDur)` 与标准 LRC `[mm:ss.xx]` 时间轴，归一化中日英多歌手标题后输出至前端。
6. **解密自检验证**：
   - 运行 `cd src-tauri; cargo test` 会自动运行全部 12 项核心单测，校验 QRC 3DES 解密向量回环、未转义引号截断防护、专辑同名区分、单字歌名防误匹配、双语单调一对一对齐、SMTC 多值 MIME 清洗以及实时 DSP / RNNoise 稳定性。

## 开发与构建

工具链位于 `D:\Env\rust` 与 `D:\Env\BuildTools`：

```powershell
# 迭代快速构建（~15s 增量，输出至根目录 Lyra.exe）
powershell -ExecutionPolicy Bypass -File .\fast-build.ps1

# 完整 LTO 精简正式版构建
powershell -ExecutionPolicy Bypass -File .\build.ps1

# 开发热重载模式
powershell -ExecutionPolicy Bypass -File .\dev.ps1

# 运行 Rust 核心单元测试（QRC 3DES 解密 / 歌词匹配 / 实时 DSP / RNNoise）
cd src-tauri; cargo test
```
