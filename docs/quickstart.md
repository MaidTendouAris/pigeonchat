# 快速开始

## 下载后运行

从 [GitHub Releases](https://github.com/MaidTendouAris/pigeonchat/releases/latest) 下载对应平台的压缩包并完整解压。加入已有社区只需 Windows 桌面客户端，跳到[首次连接与开服](#首次连接与开服)即可。使用 0.6.x 社区时先确认服主的升级时间，见[旧版过渡](versioning.md#从旧版过渡)。

| 压缩包 | 可执行程序 |
| --- | --- |
| Windows x64 ZIP | `pigeon-desktop.exe` 桌面端、`pigeon-server.exe` 服务端、`pigeon-update.exe` 维护工具 |
| Linux x64 GNU tar.gz | `pigeon-server` 服务端、`pigeon-update` 维护工具、`pigeonchat` [无界面 Bot 客户端](bot-mcp.md#linux-配对与常驻) |

本机试开服务器时，在解压目录运行对应命令。英文控制台中的 `TLS SHA-256 fingerprint` 是供成员核对的证书指纹，`One-time owner token` 是仅供服主使用的一次性令牌，请勿分享包含令牌的截图。以下命令只监听本机。允许其他电脑接入时，请改用可达的监听地址，见[监听与目录](server.md#监听与目录)。

```powershell
# Windows PowerShell
.\pigeon-server.exe --data .\data --bind 127.0.0.1:32579
```

```sh
# Linux
./pigeon-server --data ./data --bind 127.0.0.1:32579
```

Windows 版附带 `examples/SoftClick.pcsound`。要试听，请在「设置 → 事件提示音」导入音效包并逐项播放。详见[制作与导入](sound-packs.md)。

## 从源码运行

- 桌面端使用 gpui-kit 1.2.0。安装 rustup 后，在项目目录运行 Cargo 会按 `rust-toolchain.toml` 使用 Rust 1.100.1，不影响其他项目的默认工具链。
- Windows 桌面端需要 Visual Studio 的「使用 C++ 的桌面开发」工作负载、Windows SDK、CMake 和 Git。用 CMake 构建随包提供的 Opus，用 Rust 的 SQLite 绑定构建 SQLite。
- Linux 无界面服务端需要 Rust 和可用的 C 编译工具链。只构建 `pigeon-server` 时，Cargo 会跳过桌面和音频包。要编译 Linux Bot 客户端，还需 CMake 或 libopus 开发包，见[Linux 配对与常驻](bot-mcp.md#linux-配对与常驻)。

1. 在项目根目录启动服务端。

   ```sh
   cargo run --locked -p pigeon-server -- --data ./data --bind 127.0.0.1:32579
   ```

2. 在另一个终端打开客户端。

   ```sh
   cargo run --locked -p pigeon-desktop
   ```

## 首次连接与开服

1. 打开 `pigeon-desktop.exe`，在「加入服务器」填写服主提供的地址和自己的昵称。本机测试填写 `127.0.0.1`。普通地址省略端口时使用 `32579`。如社区有要求，填入邀请码和服务器密码。
2. 点击「连接服务器」，核对客户端显示的 SHA-256 指纹与服主提供的一致后，选择「已核对，信任并连接」。
3. 如果是自己开服，在「设置 → 当前服务器 → 概览与访问」输入服务端首次启动时显示的服主令牌。成功后，频道栏会出现新建频道和管理入口。
4. 新服务器自动进入文字频道「大厅」，可以直接发消息。在「当前服务器 → 消息与频道」按需启用语音频道文字、在线私聊、历史搜索和留言。
5. 双击「语音频道」加入，按住 **F8** 发言。在「设置 → 语音输入」查看麦克风电平，在「语音输出」播放测试音。

跨电脑连接时，默认 QUIC 模式需要可达的 UDP 32579（通话和控制）及可选的 TCP 32579（文件）。WSS 模式仅需 TCP，地址写作 `wss://域名`，省略端口时使用 443。使用其他端口时，在「高级设置」填写端口号，或直接粘贴带端口的完整地址。首次加入若需要邀请码，向服主或管理员领取后在连接页填写。详见[传输与邀请](server.md#传输与邀请)。

## 同时运行两个本机客户端

每个客户端使用独立的资料目录，避免两次连接争抢同一身份。在另一个 PowerShell 窗口运行下面的命令。结束后清除当前终端中的环境变量。

```powershell
$env:PIGEONCHAT_PROFILE = Join-Path (Get-Location) '.test-artifacts\client-2'
cargo run --locked -p pigeon-desktop
Remove-Item Env:PIGEONCHAT_PROFILE
```

打开语音频道文字后，两个客户端加入同一语音频道可验证消息投递。切到文字频道可检查未读和历史。使用耳机和独立输入设备可减少本机音频串扰。在 Windows 压缩包内运行时，可把上面的 Cargo 命令换成 `.\pigeon-desktop.exe`。

## 试传第一个文件

文件功能初始关闭。要在频道试发图片，确认文字频道和历史留存已开启。进入「服务器设置 → 文件传输 → 文字频道附件」，只开启图片并保存。用附件按钮添加一张小 PNG 并发送，让第二个客户端打开该频道检查缩略图。详见[聊天媒体与离线成员](chat-media.md)。

要测试一对一文件直连，请使用 QUIC，先在「消息与频道」开启在线私聊。用服主客户端打开「服务器设置 → 文件传输 → 高级传输设置」，点「仅直连模式」，开启所需的「图片」「视频」或「其他文件」，再点「保存并应用」。由服主向另一个在线身份发起私聊，用附件按钮选择文件并确认直连。接收者核对发送者及地址披露提示，选择「另存为」并使用新文件名。按 **Ctrl + J** 查看进度。默认访客可以接收，如要反向发送，请先由服主授予成员角色。

若直连超时，可在双方确认后重试。服务器中转、留存及离线投递均需服主单独授权。详见[管理与备份](server.md#文件传输)和[接收与恢复](client.md#接收与恢复)。
