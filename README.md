<div align="center">
  <img src="apps/desktop/assets/pigeonchat.svg" width="96" height="96" alt="PigeonChat Logo" />
  <h1>PigeonChat</h1>
  <p><strong>面向游戏小队与小型社区的自托管语音与轻量文字聊天应用</strong></p>
  <p>类自部署 Discord 的桌面工作区 · 更接近 TeamSpeak 3 的语音内核与频道治理 · 专为低配自建服务器设计</p>

  <p>
    <img src="https://img.shields.io/badge/Rust-1.100%2B%20%7C%20Edition%202024-orange?logo=rust" alt="Rust" />
    <img src="https://img.shields.io/badge/Transport-QUIC%20%2F%20TLS%201.3%20(v3)-235FCE" alt="QUIC" />
    <img src="https://img.shields.io/badge/Audio-Opus%2048kHz%20%C2%B7%20AEC3-159C95" alt="Audio" />
    <img src="https://img.shields.io/badge/Desktop-GPUI%20(Windows%20%E4%BC%98%E5%85%88)-2B6DE2" alt="GPUI" />
    <img src="https://img.shields.io/badge/Storage-SQLite-003B57?logo=sqlite" alt="SQLite" />
  </p>

  <p>
    <a href="#项目定位为什么更接近-teamspeak">项目定位</a> ·
    <a href="#核心特性">核心特性</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="#常用快捷键">快捷键</a> ·
    <a href="#架构与目录">架构一览</a> ·
    <a href="#当前限制与路线图">限制与路线图</a> ·
    <a href="#文档导航">完整文档</a>
  </p>
</div>

---

## 项目定位：为什么更接近 TeamSpeak？

PigeonChat 在桌面布局上采用了大家熟悉的**自部署 Discord 风格**（侧栏服务器书签、语音频道与文字频道树、私聊、消息中心、文件卡片与双语界面），同时由 **Rust + QUIC + SQLite** 驱动服务端、原生 **GPUI** 驱动桌面端，力求零中心账号、单端口开服、低资源占用。

与托管在大型云基础设施上的 Discord 不同，自部署环境下的服务器性能、磁盘和公网带宽层次不齐（从家用主机到 2 核 2 GB / 3 Mbps 入门云主机不等）。因此，PigeonChat 在设计上**始终以实时语音频道稳定为第一优先级**，对重云端、高带宽和高常驻开销的功能做了刻意克制——例如**不提供离线消息推送**，文字历史与文件传输默认全部关闭且内置严格配额。

> [!NOTE]
> **简而言之**：在当前版本中，PigeonChat 的实际能力边界与运维体验**更接近现代化的自托管 TeamSpeak 3**，适合开黑小队、熟人语音房和小型私密社区，而非全功能云端 Discord 替代品。

### 能力边界一览

| 维度 | 当前已具备（偏向 TeamSpeak 3 体验） | 刻意克制 / 暂未提供（与云端 Discord 的差异） |
| --- | --- | --- |
| **实时语音与调度** | QUIC + 48 kHz Opus、按键说话 / 语音激活 / 持续传输、定向喊话、优先发言、频道指挥官、申请发言、本地降噪与回声消除 | 无视频通话、无屏幕共享（支持 Windows 应用声音混音） |
| **离线消息与提醒** | 支持文字频道未读游标与受限「离线留言」收件箱，成员重连上线后拉取 | **无离线消息推送**（无移动推送网关 / APNs / FCM 或常驻云端通知服务） |
| **文字与历史存储** | 语音频道实时文字（不落盘）、按需开启的文字频道分页与历史检索，带保留天数、条数及带宽上限 | 默认关闭；不做无限期全量归档与全局跨服检索 |
| **文件与媒体分享** | 默认关闭；支持双方确认的 P2P 直连、一对一不落盘内存中转、受限小文件留存与语音保护自动暂停 | 不作为长期图床或大文件网盘，不自动下载或托管服务端缩略图 |
| **账号与连接模型** | 无中心账号注册；本机 Ed25519 密钥身份 + 首次连接 SHA-256 证书指纹校验，单进程单社区 | 客户端同时仅保持一条服务器连接，无跨服联邦与官方云中继 |
| **平台形态** | 服务端支持 Windows / Linux；原生 GPUI 桌面端（Windows 优先） | 无网页端、无移动端；macOS / Linux 桌面端尚未完成适配验收 |

---

## 核心特性

### 🎙️ 低延迟语音与 TeamSpeak 级通话控制

- **语音和文件分开传输**。默认使用 **UDP 32579** 承载语音和控制，用 **TCP 32579** 传文件。TCP 不通时，文件[自动回退到独立的 QUIC 连接](docs/voice-transport.md)。通话中，控制流走 QUIC 可靠流、音频帧走 QUIC 数据报，48 kHz 单声道 Opus 编码，内置抖动缓冲、丢帧补偿、接收端自动增益、逐人 0%–300% 音量滑块与本机静音。
- **完整发言模式**：支持**按键说话**（默认 `F8`，Windows 支持游戏失焦触发）、**语音激活（VAD）** 与**持续传输**。
- **小队指挥调度**：支持跨频道**定向喊话**（按住 `F9` 对个人名单或所有频道指挥官发言）、**优先发言**（发言时平滑压低其他成员混音音量）、**频道指挥官**、受限频道**申请发言**以及可逐项开关的分类事件提示音。
- **内置通话降噪与音频工具**（[详见客户端手册](docs/client.md#通话降噪)）：
  - **通话前处理**：默认关闭，按需启用四档背景降噪与回声消除（基于 Sonora 0.3 / AEC3）及独立键盘声抑制，可在设置中实时对比处理前后电平。
  - **实时耳返试音**：离线可用，在「设置 → 语音输入 → 语音测试」实时试听处理后的麦克风效果，测试期间自动暂停对外发言。
  - **Windows 应用声音共享**：基于 WASAPI 进程树环回捕获指定游戏、音乐播放器或浏览器音频，独立调节共享音量并与麦克风混音发送，不捕获全系统声音。

### 🌳 频道树与分级权限治理

- **灵活的频道模型**：支持多级频道分组、永久 / 半永久 / 临时语音频道、永久文字频道、多行频道简介、人数上限、频道密码、同级拖放排序、成员拖动与按分支取消订阅隐藏。
- **角色与安全治理**：内置 **服主 / 管理员 / 成员 / 访客** 四级角色，独立控制频道的查看、加入、发言和发消息权限；支持临时发言授权、服务端禁麦、踢出、封禁、加盐 PBKDF2 服务器连接密码、服务器公告与管理审计。

### 💬 克制可控的文字聊天与消息中心

- **默认关闭，按需开启**：新开服务器默认关闭语音频道文字、文字频道、在线私聊、历史搜索与离线留言，由服主在「设置 → 书签与连接 → 当前服务器 → 消息与频道」随时热配置（[详见频道与消息](docs/messaging.md)）。
- **会话清晰隔离**：
  - **语音频道文字**：仅实时投递给当前在场成员，服务端不写入历史或检索索引，离开即清空。
  - **文字频道**：按 20 条分页加载、跨重连保留已读游标、支持频道内历史检索（`Ctrl + F`），默认保留 7 天 / 每频道 500 条（可调，或通过 `history_days = 0` 彻底禁用持久化）。
  - **在线私聊与离线留言**：普通私聊仅在线双方投递、带收发回执且不归档；成员及以上可显式发送受数量与天数限制的离线留言。
- **低配保护机制**：内置字符长度上限、单人及全服发送频控与聊天出口令牌桶限速（默认 256 kbps），避免文字流量挤占语音。

### 🎮 Windows 无注入游戏内覆盖与性能监视

- **零注入透明覆盖层**：使用 Windows 原生 Direct2D / DirectWrite 分层窗口绘制，**不注入游戏进程、不读取游戏内存、支持鼠标点击穿透**，适用于无边框全屏游戏（[详见游戏内覆盖](docs/client.md#游戏内覆盖)）。
- **语音栏与消息提示**：左侧中上方随语音活动平滑淡入淡出（支持空闲收起或常驻，紫色标识定向喊话）；右下角仅显示当前语音频道其他成员的新消息，支持隐藏正文与背景全透明调节。
- **离线可用性能面板**：四角可停靠、12 项指标自由勾选，包含基于 Windows ETW 的 DXGI / Direct3D 9 提交 FPS、帧时间、均值 / 1% / 0.1% Low、滚动帧时间柱状图，以及 CPU / RAM / GPU / VRAM 与当前通话 RTT / 丢包。*(帧率采集需要 Windows 性能日志权限，权限不足时平滑显示「—」且不影响资源数据)*。

### 📦 语音优先的可控文件传输

- **[可选 Cloudflare R2 存储](docs/r2.md)** 由服主设置总容量和分流范围。新留存附件可直传直下，默认仅保留服务端校验文件，单文件上限单独设置。

- **[本地聊天缓存](docs/chat-media.md#本地缓存)** 默认 2 GiB，支持容量调整、清理和关闭。重启后按页校验文字频道历史，补齐缺失正文并复用已验证的本地媒体。图片和视频与普通消息共用布局，列表支持平滑滚动。
- **[聊天媒体与离线成员](docs/chat-media.md)**。服主可单独设置文字频道的图片、视频、通用文件和大小上限。聊天中支持拖放、粘贴、上传占位、自动加载小图和实时进度。点击缩略图可打开查看器，Windows 支持播放本地音视频。开启留言后，成员可从离线名单给第一次联系的人留言。

- **默认关闭，三级路径独立授权**（[详见服务端限额](docs/server.md#文件传输) / [客户端收发](docs/client.md#收发文件)）：
  1. **双方确认直连（P2P）**。使用专用 TCP 或 QUIC 连接并经双向 Ed25519 验签，不消耗服务器文件流量。
  2. **一对一内存中转**：两段独立加密连接转发，应用层按 32 KiB 块逐段转送，**服务端不落盘**。
  3. **受限小文件留存**：支持频道分享、离线附件投递与本机缩略图/视频封面预览，严格受全服 / 个人 / 频道配额与自动清理水位约束。
- **面向低配主机的带宽保护**：内置默认 3 Mbps 出口预算、动态限速、UTC 每日流量账本与**语音保护机制**（网络过载时自动暂停服务器文件流量）；支持断点续传、SHA-256 完整性校验与服主一键紧急停传。

### 🔐 零中心依赖与现代桌面体验

- **加密身份与防中间人**：本机 Ed25519 密钥认证（Windows 下由 DPAPI 加密保护），支持口令加密导出 `.pcid` 跨机迁移；首次连接通过核对服务端 TLS 1.3 SHA-256 指纹建立信任。
- **轻量原生 UI**：基于 `gpui-kit` 打造，提供侧栏服务器书签（支持自动加密保存服务器密码与默认频道）、本机联系人（`Ctrl + K`）、消息中心（铃铛入口）、离开状态、戳一戳与**简体中文 / English** 双语切换。

---

## 快速开始

> [!IMPORTANT]
> 当前应用协议为 **v3**，服务端与客户端的完整应用版本和协议号都必须一致。升级已有服务器前请先备份数据，再同步更新服务端与客户端。

### 1. 环境准备

- **使用预编译包（Windows x64）**：解压后运行 `pigeon-server.exe` 与 `pigeon-desktop.exe`，`pigeon-update.exe` 仅供本机维护，详见 [快速开始](docs/quickstart.md)。
- **桌面端更新**。默认每 24 小时检查一次 GitHub 正式版，可在「设置 → 软件更新」手动检查。Windows x64 支持确认下载、校验和安装重启。见[发布与回退](docs/updates.md)。服主登录时会另行检查服务端更新，详见[服务端升级与回退](docs/server-updates.md)。
- **从源码构建**：
  - 安装 `rustup` 后，Cargo 会按 [`rust-toolchain.toml`](rust-toolchain.toml) 自动使用 **Rust 1.100.1**。
  - **Windows 桌面端**：需要 Visual Studio「使用 C++ 的桌面开发」工作负载、Windows SDK、CMake 与 Git。
  - **Linux 无界面服务端**：仅需 Rust 与 C 编译工具链；单独编译 `pigeon-server` 时会自动跳过桌面与音频依赖。

### 2. 启动服务端与客户端

在两个终端中分别运行（本机联调）：

```sh
# 启动自托管服务端（公网或局域网开服请改为 --bind 0.0.0.0:32579 并放行 UDP 和 TCP 32579）
cargo run --locked -p pigeon-server -- --data ./data --bind 127.0.0.1:32579

# 启动桌面端
cargo run --locked -p pigeon-desktop
```

### 3. 首次开服配置

1. **核对指纹连接**：在客户端输入昵称并连接 `127.0.0.1:32579`，与服务端控制台输出的 **TLS SHA-256 指纹**核对无误后信任并连接。
2. **领取服主权限**：打开「设置 → 书签与连接 → 当前服务器」，输入服务端首次启动时控制台打印的**一次性服主令牌**。
3. **按需开启功能**：聊天和文件传输默认关闭，可在当前服务器设置页按带宽与需求开启「消息与频道」及「文件传输」。
4. **开始语音**：双击频道加入，默认按住 **`F8`** 即可发言。

### 4. 常用服务端命令

| 命令 | 说明 |
| --- | --- |
| `pigeon-server --data ./data --bind 0.0.0.0:32579` | 启动服务端并在指定地址监听 UDP 和 TCP |
| `pigeon-server --data ./data owner-token` | 首次领取前重新生成一次性服主令牌 |
| `pigeon-server --data ./data backup ./backup.sqlite3` | 在线创建一致的 SQLite 数据库快照（不含附件） |
| `pigeon-server --data ./data backup-full ./full-backup` | 停服后完整备份数据库、配置、证书与已完成留存附件 |
| `pigeon-server --data ./data clear-password` | 停服后从本机清除忘记的服务器连接密码 |

---

## 常用快捷键

| 快捷键 | 功能 |
| --- | --- |
| **`F8`** | 按键说话（可在设置中重新绑定，Windows 支持游戏失焦触发） |
| **`F9`** | 按住定向喊话（当按键说话设为 F9 时自动切换为 `F10`） |
| **`Ctrl + Shift + M`** | 开关麦克风静音 |
| **`Ctrl + Shift + D`** | 开关耳机静音 |
| **`Ctrl + F`** | 搜索当前文字频道的历史记录 |
| **`Ctrl + K`** | 打开本机联系人与收藏列表 |
| **`Ctrl + J`** | 打开文件传输管理器 |
| **`Ctrl + ,`** | 打开或退出设置 |

---

## 架构与目录

```mermaid
flowchart LR
    UI["GPUI 桌面端 (apps/desktop)"] <--> CORE["客户端核心 (crates/client-core)"]
    CORE <--> AUDIO["音频管线 (CPAL · Opus · Sonora AEC3)"]
    CORE <-->|"QUIC 可靠流 · 控制"| SERVER["自托管服务端 (apps/server)"]
    CORE <-->|"QUIC 数据报 · 实时语音"| SERVER
    CORE <-->|"文件 · TLS/TCP 优先，独立 QUIC 回退"| SERVER
    CORE -.->|"P2P · 双方确认直连"| PEER["对端客户端"]
    SERVER <--> DB[("SQLite + attachments/")]
```

| 路径 | Crate | 职责 |
| --- | --- | --- |
| [`apps/desktop`](apps/desktop) | `pigeon-desktop` | GPUI 桌面窗口、侧栏工作区、频道树、消息/文件界面、Windows 游戏内覆盖与性能监视 |
| [`apps/server`](apps/server) | `pigeon-server` | QUIC 入口、频道与权限裁决、消息与音频转发、文件限速调度、SQLite 持久化与备份命令 |
| [`crates/client-core`](crates/client-core) | `pigeon-client` | TLS 指纹校验、Ed25519 签名认证、加密身份与偏好存储、重连与文件传输状态机 |
| [`crates/audio`](crates/audio) | `pigeon-audio` | 设备热恢复、采样转换、PTT/VAD 门控、降噪/AEC3/键盘声抑制、Opus 编解码、应用混音与实时耳返 |
| [`crates/protocol`](crates/protocol) | `pigeon-protocol` | v3 协议版本、身份挑战、控制帧、事件模型、语音数据报与文件传输协议定义 |
| [`crates/releases`](crates/releases) | `pigeon-releases` | 桌面端和服务端共用的 GitHub Release 查询与下载校验 |
| [`apps/updater`](apps/updater) | `pigeon-update` | 本机签名、验签、备份、升级与回退工具 |

---

## 当前限制与路线图

PigeonChat 仍处于持续演进与实机验收阶段，部署前请留意以下边界（完整规划见 [路线图](docs/roadmap.md)）：

- **单实例容量上限**：当前单服务端进程限制最多 **64 个在线会话**与 **128 个频道**（单进程单社区）；实际可用并发取决于同时发言人数、转发规模及服务器带宽。
- **平台支持现状**：服务端可跨平台部署于 Windows / Linux；桌面端目前为 **Windows 优先**，应用声音共享、游戏内覆盖和性能面板依赖 Windows 原生接口，macOS / Linux 桌面端尚未完成适配验收。
- **待外部实机验收项**：直连模式仅使用登录观测地址与双向探测（无外部 STUN/TURN），复杂公网 NAT 穿透、双机长时间真实通话听感（目标局域网 P95 ≤ 150 ms）、低配云主机实测及实机游戏覆盖开销仍在持续验证中（详见 [文件传输验收记录](docs/file-transfer-verification.md) 与 [开发与验收](docs/development.md)）。
- **后续方向**：同时连接多台服务器、同进程多虚拟服务器、自定义服务器组与细粒度 Power/Needed Power 权限体系、多套喊话热键、空间音频与跨平台桌面端完善。

---

## 文档导航

| 文档 | 内容概览 |
| --- | --- |
| [快速开始](docs/quickstart.md) | 预编译包运行、构建环境准备、首次开服与双客户端联调 |
| [媒体使用指南](docs/chat-media.md) | 文字频道附件开关、自动加载边界、播放器与离线名单 |
| [频道与消息](docs/messaging.md) | v3 协议升级、默认开关、未读与留存策略、媒体预览及低配带宽限制 |
| [客户端手册](docs/client.md) | 频道与密码、公告与留言、联系人、定向喊话、降噪耳返、游戏覆盖与收发文件 |
| [桌面端更新](docs/updates.md) | GitHub Release 包制作、版本提示、安装与回退 |
| [服务端升级与回退](docs/server-updates.md) | 版本匹配、服主登录提醒、签名发布、维护工具和手动回退 |
| [服务端手册](docs/server.md) | 监听与端口、角色权限、配置项、文件低配预设、在线/完整备份与恢复 |
| [架构与协议](docs/architecture.md) | Workspace 边界、TLS/Ed25519 握手、音频管线、游戏覆盖与文件调度原理 |
| [语音优先与文件回退](docs/voice-transport.md) | 接收端自动增益、TCP 文件和独立 QUIC 回退的测试结果 |
| [早期文件传输验收记录](docs/file-transfer-verification.md) | 拆分文件连接前的直连与中转验证、配额清理及模拟数据 |
| [开发与验收](docs/development.md) | 编译回归测试、环回容量测试与真实设备验收清单 |
| [路线图](docs/roadmap.md) | TeamSpeak 3 对齐范围、里程碑与性能目标 |

---

## 第三方声明

- 语音回声消除与背景降噪模块基于 Sonora 0.3（WebRTC Audio Processing 衍生实现），相关许可声明见 [`docs/Sonora-LICENSE.txt`](docs/Sonora-LICENSE.txt)。
- 核心依赖包括 [gpui-kit](https://crates.io/crates/gpui-kit)、[quinn](https://github.com/quinn-rs/quinn)、[opus](https://opus-codec.org/)、[cpal](https://github.com/RustAudio/cpal) 与 [rusqlite](https://github.com/rusqlite/rusqlite)。
