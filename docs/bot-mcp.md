# 机器人与 Linux 无界面客户端

Bot 功能从 0.6.0 引入。桌面端、Linux CLI 和服务端按[协议号](versioning.md)检查连接兼容性。配对与 Bot 登录还需要服务端支持相应功能。使用已发布的旧版时，仍需满足该版本的连接限制。新建测试社区时需单独指定数据目录和空闲端口，切勿用测试实例直接打开正式社区的数据。

机器人使用独立的 BOT 身份和设备密钥。每个社区内一个真人只能绑定一个机器人，机器人同时只在一台设备上运行。真人离线时 Linux 设备仍可在线。PigeonChat 负责社区连接、本机 MCP 和权限检查，模型、工具调用策略、事件等待和持续运行由外部程序负责。

## 从桌面开始

1. 服主在「服务器设置 → 机器人」或「设置 → MCP 与机器人」开启服务器策略。默认关闭，启用后默认限服主和管理员，仅开放引用回复。逐项点击即可调整功能上限，变更对社区内所有机器人生效。
2. 在同一页填写名称，可选头像，选择至少一个频道。聊天助手只需引用回复。只读助手需要先由服主允许读取历史。自定义时可分别勾选发言、全量事件、附件、管理、语音等。选择授权时请预先告知频道成员，消息可能交给外部服务。
3. 本机使用「在本机运行」，核对设备后确认。退出客户端会结束本机机器人。下次可在同一页启动。多社区同时运行请选不同的空闲 MCP 端口。要保留独立设备常驻，请使用下方的 Linux 配对。
4. 本机运行时，选择 Codex、Claude Code 或通用模板，复制配置。为每个 Agent 填不同名称，明确选择它能使用的功能与频道，点击「生成并复制凭据」。同名凭据会被替换。把凭据保存到该 Agent 的私有环境变量 `PIGEONCHAT_MCP_TOKEN` 并清空剪贴板。模板不包含密钥。可用「测试连接」进行只读自检。
5. 设备状态页可刷新连接状态、查看最近操作、重新选择权限、暂停或解绑。切换设备会断开旧连接。暂停和资格丢失会停止当前连接，恢复后需要在运行设备上重新启动。解绑后必须重新授权。单独撤销一个 Agent 不影响其他凭据。

服务端按真人当前角色、服务器策略、所选频道、Bot 授权和操作权限取交集。运行设备还会核验 Agent 的工具、频道及能力范围。管理员操作需本人在线并在 60 秒内核对具体请求，一次批准仅适用于一个操作。拒绝、超时、会话变化或目标权限变化时均可能导致请求失败。禁止无人值守批准。服务器密码、身份备份、真人私信、离线留言、本机历史缓存和任意文件读写均不开放。

## Linux 配对与常驻

解压 [Linux x64 正式版](https://github.com/MaidTendouAris/pigeonchat/releases/latest)后，在解压目录运行 `./pigeonchat -nogui --pair`。无需桌面显示、麦克风或声卡。

Windows 便携包中的 `pigeon-desktop.exe` 也可以用 `-nogui` 进入同一命令行入口。例如在 PowerShell 运行 `.\pigeon-desktop.exe -nogui --help`。用户服务相关命令仅适用于 Linux。

也可在有 Rust 工具链的 Linux 上单独编译 CLI。需要原生编译工具和 CMake 或可用的 libopus 开发包。

```bash
cargo build --locked --release -p pigeon-bot
./target/release/pigeonchat --version
./target/release/pigeonchat -nogui --pair
```

在安装目录中也可直接运行 `./pigeonchat -nogui --pair`。按提示输入社区地址和设备名。普通地址默认端口为 32579，也可用服务器提供的 WSS 地址。与桌面端核对社区证书指纹，再按提示输入服务器密码。Linux 显示的八位配对码有效期五分钟。

在桌面端同一社区的「MCP 与机器人 → 添加 Linux 设备」输入配对码，核对设备名、指纹前 12 位、当前绑定及新权限后批准。配对码只用来定位这一次请求。无需复制真人私钥或模型密钥。配对中请保持 CLI 进程运行。成功后在该机器另开终端执行以下命令。

```bash
./pigeonchat --status
./pigeonchat --mcp-config --issue Codex
./pigeonchat --mcp-config --client "Claude Code"
./pigeonchat --logs
```

签发命令会向当前终端输出一次密钥。不要将输出写入工单、共享日志或仓库。首次签发默认具备引用回复，后续签发默认不具备写权限。设置 Agent 的环境变量后，可在同一环境中用 `./pigeonchat --test` 只读调用 `get_self`。已有凭据可用 `./pigeonchat --mcp-config --revoke Codex` 撤销。

用 `--profile NAME` 指定配置档，默认 `default`。名称由 1 至 80 个英文字母、数字、短横线或下划线组成。一个配置档绑定一个社区。其他社区请使用新配置档和独立端口。配对时用 `--address` 指定社区地址（如 `chat.example.com:32579`），`--device` 指定设备名，`--port` 指定本机 MCP 监听端口（默认 `32580`），后续用 `--setup` 修改本机端口及文件交换目录。重配会重置本机 Agent 配置。配置目录默认位于系统本地数据目录的 `PigeonChat/bots/NAME` 下，设置 `PIGEONCHAT_PROFILE` 可替换根目录。请使用专用非特权账户。Linux 依靠账号与目录权限保护密钥，目录权限为 0700。可用服务凭据目录 `CREDENTIALS_DIRECTORY` 中的 `server-password` 提供密码，配对与常驻应使用同一来源。

先结束配对前台进程，再选前台或用户服务运行。无 systemd 时使用前台命令交给进程管理器。系统需支持用户服务，并允许该用户在注销后继续运行，方可无人登录常驻。安装服务前将二进制放到稳定路径。单个配置档只允许一个实例。

```bash
./pigeonchat -nogui
# 或在 Linux 用户会话中注册服务
./pigeonchat --install-service
./pigeonchat --start
./pigeonchat --status
./pigeonchat --stop
```

`community` 表示社区会话，`mcp` 为本机监听地址，`agents_recent` 是两分钟内活动过的凭据数，`last_event_read` 是最近取到非空批次的 Unix 秒数，0 表示还没有取到。队列长度、峰值和重连次数分别为 `queue`、`peak` 和 `reconnects`。状态文件约每十秒更新。证书不符、解绑、版本不匹配、密码错误时先处理原因，避免循环重试。

## Agent 配置与事件

MCP 使用 Streamable HTTP 和 Bearer 凭据。仅在本机 IPv4 回环地址监听，默认 `http://127.0.0.1:32580/mcp`。不应向互联网暴露此端口。Codex 的配置示例如下，凭据交给启动 Codex 的环境。

```toml
[mcp_servers.pigeonchat]
url = "http://127.0.0.1:32580/mcp"
bearer_token_env_var = "PIGEONCHAT_MCP_TOKEN"
```

0.7.1 的[工具定义](../crates/bot/src/tools.rs)包含 59 项，实际可见工具以当前 Agent 的 `tools/list` 为准。首次接入可按下面的步骤验证文字收发。

1. 用 `get_self` 和 `list_channels` 检查机器人身份与可见频道。成员 ID 是单个 Bot 范围内的不透明标识。
2. 调用 `subscribe_events`，默认订阅允许频道的 `message.mentioned`。在真人桌面端输入 @，从候选列表选中该 Bot。直接粘贴同名文本不会触发。切换文字频道不影响独立订阅。
3. 调用 `wait_for_events`，最长等待 25 秒。用返回的 `cursor` 续读，或在同一个授权下省略游标。每批最多 32 项。按 `event_id` 去重。每个 Agent 独立订阅，多个写入者可能分别回复。机器人消息默认不触发其他机器人。
4. 用事件的 `channel_id`、`message_id`、回复正文 `text` 和唯一 UUID `request_id` 调用 `reply_message`。同一次发送重试时沿用原 UUID。结果未知时先核对消息，尤其不要盲目重复管理操作。
5. 队列最多保存 512 项、1 MiB。遇到 `gap` 时按权限补查 `get_mentions` 或 `get_messages`。进程重启需重新订阅。断网重连不重放旧写入。使用 `unsubscribe_events` 停止订阅。

工具调用会校验字段名和类型。分页 `offset` 从 0 开始。`timeout_ms` 可填 0 至 25000 的整数，省略时等待 15 秒。事件名可在 `subscribe_events` 的输入定义中查看，空数组表示接收授权范围内的全部事件。

### 频道与成员

- `list_channels`、`get_channel` 和 `get_permissions` 中的 `join` 表示可加入语音，`chat` 和 `reply` 表示可以在文字频道主动发言和引用回复。仅有引用回复权限时仍须明确提及该 Bot。文字频道的 `get_voice_members` 返回空列表。
- `list_bans` 需要管理授权。将结果中的 `member_id` 原样传给 `unban_member`，无需保存成员的真实身份指纹。封禁列表最多返回服务端当前列出的 128 项，每页 50 项。解封仍需本人批准。`set_member_role` 仅接受 `guest`、`member` 或 `admin`。
- `update_channel` 可用 `text_only` 转换未使用的永久频道，需本人审批。不能转换分组、最后一个文字频道或有历史消息或附件的文字频道。转成文字频道前需移除密码并将人数上限设为 0。封禁名单查询、类型转换与请求编号回传需要服务端支持相应功能。

仅配置 MCP 不会自动唤醒空闲会话。需要持续响应时，请让独立的 Agent 或调度程序主动等待并处理事件。将消息、文件名和附件当作不可信输入，避免给公共频道机器人接入带有个人文件和命令执行权限的开发会话。

### 授权范围

可用 `--mcp-config --issue NAME --channels 1,2 --caps 129 --tools get_self,get_mentions,reply_message` 限制频道、功能位和工具。省略频道或工具时仍受 Bot 上限约束。功能位按下表相加。

| 数值 | 能力 |
| --- | --- |
| 1 | 历史与搜索 |
| 2 | 主动发言、编辑、撤回自己的消息和互动 |
| 4 | 全量事件 |
| 8 | 频道附件 |
| 16 | 管理请求 |
| 32 | 语音加入和输出 |
| 64 | 收听已授权的成员，需要同时具备 32 |
| 128 | 引用回复明确提及自己的消息 |

附件仅支持服务端留存的频道文件，沿用文件策略和配额。先用同一 Agent 列出附件再下载，目标文件须不存在。`list_attachments` 翻页时同时传入上一页末项的 `created` 和 `file.id`，对应参数为 `before` 和 `before_id`。上传、下载和 WAV 播放均使用配置档下的 `exchange` 或指定交换目录，只接受单个文件名。请勿将配置目录、含有私密内容的目录或不可信用户可写的目录用作交换目录。

### 语音实验

`join_voice` 让 Bot 成为独立语音成员。可独立静音、调整音量、播放 48 kHz 单声道 PCM16 WAV 和停止播放。成员默认不发送任何音频给机器人。每位发言人可在机器人设置中单独允许或撤回。声音可能被外部服务处理。离开频道、权限变化、断线或撤回时，旧输入句柄可能失效，需按当前授权重新打开。定向喊话和其他机器人的声音不进入输入流。

`open_audio_input` 和 `open_audio_output` 返回本地流句柄。向同一主机的 `/audio` 地址发 POST 请求，携带相同 Bearer 凭据和 `X-Pigeon-Stream`。发送 1920 字节为一帧 20 ms、48 kHz、单声道、有符号 16 位小端 PCM。读取时用空请求体，204 表示暂无数据，200 返回音频，`X-Pigeon-Speaker` 标识发言人的语音会话。读取过慢会丢弃旧帧。写入时，WAV 正在播放返回 HTTP 409，输出队列已满返回 HTTP 429。这两种情况都没有接收该帧，请等待后再写入。用 `close_audio_stream` 释放句柄。识别、合成、回声控制和模型对话均由外部程序负责。

## 升级与恢复

- 从 0.6.x 升级时，请与服主协调更新服务端、桌面端和 Linux 设备。即便都使用协议 v3，旧端仍可能拒绝不同系列的程序。见[版本约定](versioning.md#从旧版过渡)。
- 服务器执行 `drain` 前，停止 Bot 进程。使用用户服务时运行 `./pigeonchat --stop`，多配置档需分别指定 `--profile NAME`。保留配置目录，替换程序后用原路径和配置档重新启动。如果改变了可执行文件路径，请重新注册用户服务。
- 正常升级保留原数据库中的设备绑定。服务端内置 `backup` 与 `backup-full` 会移除备份中的设备绑定。恢复备份后需重新配对、确认授权、签发 Agent 凭据并更新 Agent 配置。
- 用 `--status` 核对社区和 MCP 状态，再用配置了 `PIGEONCHAT_MCP_TOKEN` 的终端运行 `./pigeonchat --test`。检查权限和订阅后再恢复自动回复。

## 复测

```bash
cargo test --locked -p pigeon-bot
PC_CODEX_TEST=1 cargo test --locked -p pigeon-bot --test community community -- --nocapture
PC_BOT_SOAK_SECONDS=86400 cargo test --locked -p pigeon-bot --test community cli_pair -- --nocapture
```

Codex 联调需要 Python 和带 App Server 工具调用接口的 Codex CLI，脚本使用临时配置和隔离社区，直接驱动 Codex 的 MCP 客户端，不需要模型推理。常驻测试会在临时目录启动 WSS 服务和 CLI，模拟真人退出、进程重启、社区重启、突发消息和凭据撤销。Linux 额外输出进程资源采样。请按目标环境自行决定测试时长。
