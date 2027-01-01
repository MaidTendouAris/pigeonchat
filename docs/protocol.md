# 协议 v3 客户端接入

适用于 **0.7.1**。接入桌面端以外的客户端时，先读[版本约定](versioning.md)。[历史交接](archive/README.md#客户端与服务端交接)记录各次增量，下面按一次连接的生命周期列出当前要求。

## 连接与认证

| 模式 | 入口 | 控制与语音 | 文件 |
| --- | --- | --- | --- |
| QUIC | 普通地址默认 UDP 32579 | TLS 1.3，ALPN `pigeonchat/1`。一条双向控制流，语音走数据报 | 服务端文件优先使用同端口 TCP，网络失败可回退到独立 QUIC |
| WSS | `wss://host[:port]`，客户端省略端口时用 443 | WebSocket 路径 `/pigeonchat`，二进制流内再建立源站 TLS，控制 ALPN `pigeonchat/ws/1` | 独立 WebSocket 与内层文件 TLS，禁用直连 |

切换传输需重启服务器。快照的 `active_transport` 表示当前方式，`access.text_transport` 表示下次启动的选择。代理配置和端口示例见[传输与邀请](server.md#传输与邀请)。

1. 核对并固定源站证书 SHA-256 指纹。指纹改变时暂停连接并请用户重新核对。WSS 使用内层证书，代理外层证书还需按域名和系统信任链校验。握手请求不要附加浏览器的 `Origin` 头。
2. 发送 `hello`。服务端检查 `version` 后返回 `challenge`。客户端检查 `server.protocol` 与 32 字节随机数 `nonce`。两端协议均为 3 才继续，无需比较应用版本。
3. 真人客户端用本机身份完成 `authenticate`。签名绑定本次 TLS 会话，WSS 使用内层 TLS。证书确认和协议检查完成前不得提交密码、邀请码或签名。新身份按服务器要求提供 `invite`，已登记身份重连无需再用邀请码。
4. 收到 `snapshot` 后，按 `state.me` 识别自己，以服务器返回的可见频道、在线成员及权限建立状态。重新登录后重新订阅正在阅读的频道。不能在结果不明时自动重发写操作。

认证细节见 [客户端握手](../crates/client-core/src/peer.rs)、[服务端握手](../apps/server/src/lib.rs)、[连接与 WSS 分块](../crates/protocol/src/wire.rs)。真人身份签名使用 [`auth_payload`](../crates/protocol/src/lib.rs) 定义的字节序列，Bot 另用设备证明。

## 帧与请求

控制帧由四字节大端无符号长度和 UTF-8 JSON 组成。长度只计算 JSON。顶层用 `type`，命令用 `action`，标签为蛇形小写。以下示例只展示 JSON 负载。

```json
{"type":"hello","version":3,"app_version":"0.7.1","member_tools":true,"activity":true,"tools":true,"isolated_files":true,"channel_media":true,"r2_sha256":true}
```

仅声明已实现的能力。上述六个布尔字段省略时均为 `false`。`isolated_files` 对应 Rust 的 `Hello.files`，线上字段名为 `isolated_files`。服务端能否启用相应功能还取决于当前策略、权限和快照。

| 负载 | 上限 |
| --- | --- |
| 客户端 `hello` | 4 KiB |
| 客户端认证帧 | 8 KiB |
| 普通控制帧 | 1 MiB |
| 服务端 `snapshot` | 8 MiB。超过普通上限时服务端会先移除成员头像，客户端应允许缺省头像 |

WSS 内层控制连接按 1 字节类型、2 字节大端长度、1 至 16,384 字节内容分块。类型 0 拼接成控制字节流，不能把分块边界当作 JSON 帧边界。类型 1 表示一个语音包，上限 500 字节。类型 2 表示关闭，首字节为关闭码，后续是 UTF-8 原因。独立文件连接不使用控制分块。

获得频道权限后，可用以下请求打开文字频道。用实际频道 ID 和新生成的 UUID 替换示例值。

```json
{"type":"request","id":"176fa93d-b6df-4b6a-a384-b1256f93c8c8","command":{"action":"history","channel":1,"before":null}}
```

- 按 `result.id` 匹配操作结果。分页数据、成员变化和其他事件可交错到达。搜索结果、邀请码库存和附件页支持 `request` 关联。对缺少关联字段的旧响应，避免并发发出无法区分的同类请求。
- 文字频道按 `history` 订阅，离开时发 `close_text`。历史与文件各按 20 条分页。同步编辑、表情、置顶和撤回时更新已有消息及缓存。访问权撤销后停止展示无权读取的内容。语音频道文字只实时投递，离线留言另行处理。
- 语音采用 48 kHz 单声道 Opus，每帧 960 个采样。包头为大端 `epoch: u64`、`speaker: u64`、`sequence: u32`，随后是 1 至 480 字节的 Opus 负载。客户端普通发言的 `speaker` 为 0，定向喊话仅设置最高位，服务端会写入真实发言者代号。切换会话时更新授权和路由。详见[语音与文件传输](voice-transport.md)。
- 文件任务需要独立授权。留存附件列表使用创建时间和文件 UUID 组成的游标。传输帧和限额见[文件协议](../crates/protocol/src/files.rs)。

## Bot 与成员标识

- 将成员 ID 当作不透明字符串。通过 `bot:` 前缀判断 Bot，在成员、消息和引用处显示 BOT 标识。不能通过昵称推断身份。MCP 返回的 `m_…` 句柄仅在对应 Bot 的授权范围内使用。
- 控制设备使用真人会话管理绑定和审批。Bot 使用独立设备密钥、`bot_authenticate` 和 [`device_proof`](../crates/protocol/src/bot.rs)。绑定成员的权限变化会影响 Bot。设备证明失败时不能尝试以真人身份登录。
- 需要明确提及 Bot 时，随 `mention` 命令发送目标成员 ID 和含对应昵称的正文。普通 `say` 中的相同文本不能代替明确提及。Bot 可访问的频道应提示消息可能交由外部服务处理。
- Agent 通过运行设备的[本机 MCP 接口](bot-mcp.md)访问工具。MCP 凭据、社区身份和服务器密码各有用途，不能混用。

## 联调入口

[协议类型与编解码](../crates/protocol/src/lib.rs) · [客户端会话](../crates/client-core/src/link.rs) · [服务端权限与命令](../apps/server/src/community.rs) · [自动化回归命令](development.md#协议与-bot-回归)
