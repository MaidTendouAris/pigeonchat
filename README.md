<div align="center">
  <img src="apps/desktop/assets/pigeonchat.svg" width="88" height="88" alt="PigeonChat" />
  <h1>PigeonChat</h1>
  <p><strong>给游戏小队和小型社区的自托管语音与文字聊天</strong></p>
  <p>自己开服，队友用地址和昵称加入。语音优先，聊天历史、附件和离线留言按需开启。</p>
  <p>
    <a href="https://github.com/MaidTendouAris/pigeonchat/releases/latest"><img src="https://img.shields.io/github/v/release/MaidTendouAris/pigeonchat?label=Release&amp;color=235FCE" alt="最新正式版" /></a>
    <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/Rust-1.100.1-orange?logo=rust" alt="Rust 1.100.1" /></a>
    <a href="docs/voice-transport.md"><img src="https://img.shields.io/badge/Voice-Opus%2048%20kHz-159C95" alt="Opus 48 kHz" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache%202.0-475569" alt="Apache 2.0" /></a>
  </p>
  <p>
    <a href="https://github.com/MaidTendouAris/pigeonchat/releases/latest"><strong>下载正式版</strong></a> ·
    <a href="#应用截图">应用截图</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="#游戏内覆盖">游戏内覆盖</a> ·
    <a href="#从源码构建">从源码构建</a> ·
    <a href="docs/README.md">文档中心</a>
  </p>
</div>

PigeonChat 在一台 Windows 或 Linux 主机上运行一个社区。成员使用本机身份连接，无需注册中心账号。桌面端支持简体中文和英语，可以收藏多个服务器，同一时间连接一个。在语音频道里看文字、发文件或打开私聊，通话会继续。

## 应用截图

[![PigeonChat 桌面工作区，左侧是一号小队语音通话，中间是周末联机文字频道，右侧是六位在线成员](docs/assets/workspace.jpg)](docs/assets/workspace.jpg)

| 语音输入、实时耳返和降噪 | 游戏识别、覆盖大小和性能监视 |
| :---: | :---: |
| [![语音输入设置](docs/assets/voice-input.jpg)](docs/assets/voice-input.jpg) | [![游戏内覆盖设置](docs/assets/overlay-settings.jpg)](docs/assets/overlay-settings.jpg) |

以上截图来自 Windows 桌面端，使用本机示例服务器和虚构成员。点击图片可查看原图。

> [!NOTE]
> **[v0.7.0](docs/releases/v0.7.0.md) 起按协议号判断兼容性，当前仍为 v3。** 双方采用新规则后，应用版本的前两位可以不同。
>
> **从 0.6.x 升级需协调更新服务端和客户端。** 已发布的旧版仍检查应用版本，单独升级一端会导致无法连接。请先阅读[过渡说明](docs/versioning.md#从旧版过渡)，提前准备好新版程序，停服后做完整备份。

## 快速开始

在 [GitHub Releases](https://github.com/MaidTendouAris/pigeonchat/releases/latest) 展开 **Assets**，按用途选择压缩包。

| 用途 | 下载与运行 |
| --- | --- |
| Windows x64 加入服务器 | 解压 `PigeonChat-Windows-x64-v*.zip`，打开 `pigeon-desktop.exe` |
| Windows x64 自己开服 | 使用同一压缩包中的 `pigeon-server.exe`。随包的 `pigeon-update.exe` 供主机管理员维护服务端 |
| Linux x64 GNU 自己开服 | 解压 `PigeonChat-Linux-x64-v*.tar.gz`，运行 `./pigeon-server` |
| Linux x64 GNU 常驻机器人 | 使用同一压缩包中的 `./pigeonchat -nogui --pair`，按[使用指南](docs/bot-mcp.md)在桌面端确认 |

### 加入已有服务器

1. 在「加入服务器」填写服主提供的域名或 IP，输入昵称。普通地址默认使用 `32579`，自定义端口可在「高级设置」填写，也可以直接粘贴带端口的地址。按需填写首次加入的邀请码和服务器密码，点击「连接服务器」。
2. 首次连接时，核对客户端显示的 SHA-256 指纹，确认一致后选择「已核对，信任并连接」。
3. 双击语音频道加入，默认按住 **F8** 发言。可在「设置 → 语音输入」试音，或改用语音激活、持续传输。

### 在本机试开服务器

在解压目录打开终端，按系统选择一条命令。保留终端窗口，以便查看指纹和服主令牌。Windows 上可以直接用同机客户端连接 `127.0.0.1:32579`。在另一台机器上开服时，请参考下方的跨设备配置。

```powershell
# Windows PowerShell
.\pigeon-server.exe --data .\data --bind 127.0.0.1:32579
```

```sh
# Linux
./pigeon-server --data ./data --bind 127.0.0.1:32579
```

- **领取服主权限**。在「设置 → 当前服务器 → 概览与访问」输入控制台首次启动时给出的一次性服主令牌。权限绑定到领取者的本机身份，请妥善[备份身份](docs/client.md#书签与身份迁移)。
- **开启聊天与文件**。新服务器启用文字频道「大厅」和语音频道。语音频道文字、私聊、历史搜索、留言和文件传输默认关闭。在「消息与频道」启用需要的功能，再到「文件传输」选择允许的附件类型、大小和带宽。
- **让队友接入**。上面的命令只监听本机。跨设备访问时，把 `--bind` 改为可达的网卡地址或 `0.0.0.0:32579`，按需配置防火墙及端口转发。默认 QUIC 模式使用 **UDP 32579** 承载语音与控制，**TCP 32579** 优先传文件。服主也可切换为仅使用 TCP 的 WSS，单独关闭语音或要求新身份凭一次性邀请码加入。详见[传输与邀请](docs/server.md#传输与邀请)。

桌面端在「设置 → 软件更新」检查更新。服务器升级前请[备份数据与附件](docs/server.md#留存目录和备份)，再按[服务端升级与回退](docs/server-updates.md)操作。运行 Bot 的社区还应核对[设备配对与恢复](docs/bot-mcp.md#升级与恢复)。

<details>
<summary>查看常用服务端维护命令</summary>

| 命令 | 用途 |
| --- | --- |
| `pigeon-server --data ./data owner-token` | 首次领取前重新生成一次性服主令牌 |
| `pigeon-server --data ./data backup ./backup.sqlite3` | 在线创建数据库快照，配置、证书和附件需另行备份 |
| `pigeon-server --data ./data backup-full ./full-backup` | 停服后备份数据库、配置、证书和已完成的本地留存附件 |
| `pigeon-server --data ./data clear-password` | 停服后在主机上清除忘记的服务器连接密码 |

在 Windows PowerShell 中从解压目录运行时，将命令开头替换为 `.\pigeon-server.exe`。备份请选择新路径，恢复前请阅读[服务端手册](docs/server.md#备份和恢复)。

</details>

## 核心特性

### 语音与频道管理

- **小队通话**。48 kHz 单声道 Opus，支持逐人音量、本机静音、接收端自动增益、背景降噪、回声消除和键盘声抑制。用[实时耳返](docs/client.md#语音测试)试听自己的声音。
- **跨频道调度**。按住 **F9** 向指定名单或频道指挥官喊话。支持优先发言、申请发言和临时授权。频道可分组、拖动排序，按角色限制查看、加入、发言和发消息。
- **Windows 应用声音共享**。加入语音后，点麦克风左侧的「应用声音」选择游戏或播放器。共享音频单独混音，开启时临时切到持续传输，关窗或退出语音后恢复原发言模式。[操作说明](docs/client.md#共享应用声音)
- **社区管理**。服主和管理员可在权限范围内管理在线及离线成员的角色、禁麦和封禁。全服默认允许 64 个在线会话，服主可[调整人数上限](docs/server.md#在线人数)。最多 128 个频道（含分组），实际容量取决于同时发言人数、转发规模和带宽。

### 聊天、附件与本地记录

| 会话 | 消息保存在哪里 |
| --- | --- |
| 语音频道 | 服务端只实时转发。在本机开启缓存时，桌面端可保留自己收到和发出的文字及成员进出记录 |
| 文字频道 | 服务端按保留期限和条数保存，支持分页、未读位置和频道内检索。客户端可复用已确认有权读取的缓存 |
| 在线私聊与离线留言 | 普通私聊只在线投递。单独发送的留言由服务器限时保存，收件人重连后拉取，不提供离线推送 |

- **发送附件**。可拖放文件或用 **Ctrl + V** 粘贴截图，每批最多 9 项。支持图片预览、Windows 本地音视频播放、传输进度和断点续传。
- **控制流量**。服主可分别允许双方确认的直连、一对一内存中转和服务器留存。服务器按配额和带宽限制传输，通话负载高时可暂停文件流量。留存附件可选用[私有 Cloudflare R2 存储](docs/r2.md)。
- **本地缓存**。默认上限 2 GiB，缓存文件未单独加密。可在「设置 → 界面」调整容量、清空或设为 0 关闭。[缓存范围与清理](docs/chat-media.md#本地缓存)
- **桌面交互**。收发消息时平滑跟随最新内容，向上翻阅记录时，收到新消息会保留阅读位置。切换频道、私聊和设置时显示过渡。偏好即时切换时，可在「设置 → 界面」关闭「界面过渡与交互动效」。
- **个性化**。用[主题色与高级配色](docs/client.md#主题色与高级配色)调整明暗模式下的界面。导入[音效包](docs/sound-packs.md)后可分别试听、启用或回退到内置音效。

### Bot 与 Agent

服主开启机器人功能后，获准成员可以在桌面端运行 Bot，或配对一台 Linux 设备常驻。Codex、Claude Code 等 Agent 通过运行设备提供的本机 MCP 服务使用授权工具。Bot 使用独立设备密钥，操作权限受绑定成员当前权限约束。接入前请阅读[授权、事件与语音实验说明](docs/bot-mcp.md)。

## 游戏内覆盖

在 Windows 客户端打开「设置 → 游戏内覆盖」，点「预览 5 秒」即可试调大小和透明度。下图由桌面端渲染，使用示例数据。

<table align="center">
  <tr>
    <th>性能监视 · 全部指标</th>
    <th>语音与频道消息</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/assets/overlay-performance.png" width="300" alt="性能面板显示帧时间曲线、低帧统计、温度、资源占用和通话质量" /></td>
    <td align="center">
      <p><img src="docs/assets/overlay-voice.png" width="240" alt="语音栏区分正在发言和定向喊话的成员" /></p>
      <img src="docs/assets/overlay-messages.png" width="300" alt="当前语音频道的两条新消息" />
    </td>
  </tr>
</table>

- **识别和缩放**。自动模式识别全屏应用和部分窗口化游戏。漏识别时可添加实际运行的游戏 `.exe`，想排除全屏视频时用「仅指定程序」。覆盖大小可调至 **60%–200%**，随窗口和显示器缩放适配。
- **语音和消息**。语音栏区分普通发言与定向喊话，可在空闲时收起。右下角只提示当前语音频道的新消息与频道通知，支持隐藏正文。
- **性能监视**。无需连接聊天服务器就能使用。可在四角停靠，独立选择 24 项指标，涵盖提交 FPS、1% / 0.1% Low、整机与游戏进程负载、温度、频率、功耗、显存、风扇和通话质量。帧时间曲线按实际时间推进，保留慢帧峰值，缺失样本处留空。
- **开销与兼容性**。覆盖层使用鼠标可穿透的独立窗口，不向游戏注入代码或读取游戏内存。硬件按需低频采样，取消全部帧指标后停止 ETW 跟踪。FPS 来自 DXGI / Direct3D 9 的提交事件，可能与屏幕实际显示帧率不同。部分独占全屏或限制外部窗口的游戏可能无法显示。

点击「检测本机传感器」可查看可用读数。CPU 温度可来自 HWiNFO 共享内存、LibreHardwareMonitor、OpenHardwareMonitor 或部分华硕设备的 WMI 接口。缺失数据以「—」显示。权限不足时可选择「以管理员身份重启」，Windows 授权后会断开当前通话，整个客户端将以管理员权限运行至退出。硬件与驱动支持仍会影响读数。[覆盖设置与采集说明](docs/client.md#游戏内覆盖)

## 常用快捷键

| 默认按键 | 功能 | 默认按键 | 功能 |
| --- | --- | --- | --- |
| `F8` | 按住说话 | `F9` | 按住定向喊话 |
| `Ctrl + Shift + M` | 开关麦克风 | `Ctrl + Shift + D` | 开关耳机静音 |
| `Ctrl + F` | 搜索文字频道 | `Ctrl + K` | 打开联系人 |
| `Ctrl + J` | 打开文件传输 | `Ctrl + ,` | 打开或退出设置 |

Windows 下发言键和喊话键可在游戏获得焦点时使用。在「设置 → 快捷键」可重绑或禁用四项语音快捷键，支持鼠标侧键和组合键。

## 从源码构建

安装 rustup 后，在仓库根目录运行 Cargo，工具链由 [rust-toolchain.toml](rust-toolchain.toml) 固定。Windows 桌面端需要 Visual Studio 的「使用 C++ 的桌面开发」工作负载、Windows SDK、CMake 和 Git。仅编译 Linux 服务端需要 Rust 和 C 编译工具链。

```sh
# Windows 桌面客户端
cargo build --release --locked -p pigeon-desktop

# Windows 或 Linux 服务端
cargo build --release --locked -p pigeon-server -p pigeon-update

# Linux 无界面客户端，生成 pigeonchat
cargo build --release --locked -p pigeon-bot
```

产物位于 `target/release/`。本机双客户端联调见[快速开始](docs/quickstart.md#同时运行两个本机客户端)，回归测试和覆盖层开销测量见[开发与验收](docs/development.md)。

## 架构与目录

```mermaid
flowchart LR
    UI["GPUI 桌面端"] <--> CORE["客户端核心"]
    UI --> BOT["Bot 运行时"]
    CLI["Linux CLI"] --> BOT
    AGENT["本机 Agent"] <-->|MCP| BOT
    BOT <--> CORE
    CORE <--> AUDIO["音频处理 · Opus"]
    CORE <-->|"QUIC 可靠流与语音数据报"| SERVER["自托管服务端"]
    CORE <-->|"文件 · TLS/TCP 或独立 QUIC"| SERVER
    CORE <-->|"可选 WSS · 控制、语音与独立文件连接"| SERVER
    CORE -.->|"双方确认直连"| PEER["另一客户端"]
    SERVER <--> DB[("SQLite 与附件目录")]
    CORE -.->|"授权上传与下载"| R2["可选 R2 私有桶"]
```

| 目录 | 职责 |
| --- | --- |
| [桌面端](apps/desktop) · [客户端核心](crates/client-core) · [音频](crates/audio) | GPUI 工作区与游戏覆盖、本机身份与连接、文件传输、设备与音频处理 |
| [Bot 与无界面客户端](crates/bot) | 设备配对、本机 MCP、授权工具、事件和语音流 |
| [服务端](apps/server) · [协议](crates/protocol) | 频道、权限、消息、语音转发、流量调度、持久化和协议定义 |
| [发布组件](crates/releases) · [维护工具](apps/updater) | 版本查询、下载校验、服务端升级与回退 |

## 文档导航

- **日常使用** · [客户端手册](docs/client.md) · [频道与消息](docs/messaging.md) · [媒体与离线成员](docs/chat-media.md) · [桌面端更新](docs/updates.md)
- **开服与维护** · [服务端手册](docs/server.md) · [R2 存储](docs/r2.md) · [版本兼容](docs/versioning.md) · [升级与回退](docs/server-updates.md)
- **扩展与开发** · [Bot 与 Linux CLI](docs/bot-mcp.md) · [架构](docs/architecture.md) · [客户端接入](docs/protocol.md) · [语音与文件传输](docs/voice-transport.md) · [开发与验收](docs/development.md)
- [全部文档](docs/README.md) · [历史交接、测试记录与旧版发布说明](docs/archive/README.md)

## 许可与第三方声明

项目采用 [Apache License 2.0](LICENSE)。桌面界面使用 [gpui-kit](https://crates.io/crates/gpui-kit)，网络与音频组件包括 [quinn](https://github.com/quinn-rs/quinn)、[Opus](https://opus-codec.org/) 和 [CPAL](https://github.com/RustAudio/cpal)。回声消除与背景降噪使用 Sonora 0.3，详见[第三方许可](docs/Sonora-LICENSE.txt)。
