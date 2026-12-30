# PigeonChat 0.4.0 服务端接口交接

> 本文记录 0.4.0 发布时的接口与限制。当前源码按协议号校验兼容性，接入新版本时请参阅[版本约定](versioning.md)。

服务端和桌面端同步升级至 `0.4.0`。QUIC ALPN、应用协议 v3、四字节大端长度前缀和 JSON 标签不变。正式版仍校验协议号和 `MAJOR.MINOR`，`0.3.x` 与 `0.4.x` 不能混连。版本不匹配时应提示更新并停止自动重试。

## 传输、语音和邀请

桌面入口在「设置 → 当前服务器 → 传输与邀请」。旧社区默认使用 QUIC，允许语音，自由登记身份。服务端在 SQLite 的 `meta.access_v1` 保存配置，客户端从每个 `snapshot.state` 读取以下字段。

```json
{
  "active_transport": "quic",
  "access": {
    "text_transport": "wss",
    "voice_enabled": true,
    "invite_only": false
  }
}
```

`active_transport` 为当前监听方式，`access.text_transport` 为下次启动的选择。两者不同表示等待重启。缺字段时按上述旧社区默认值处理。请依据当前连接决定传输方式，避免跟随待生效设置自动切换。

下表每项放入原有 `request.command`，仍由 `result.id` 关联请求。布尔值可设为 `true` 或 `false`。

| 命令体 | 权限与效果 |
| --- | --- |
| `{"action":"set_text_transport","transport":"wss"}` | 服主。可选 `quic` 或 `wss`，重启生效。可在重启前改回 |
| `{"action":"set_voice_enabled","enabled":false}` | 服主。立即停止转发，所有成员退出语音频道，临时发言与定向喊话状态清空。更新本地音频路由，保留文字订阅。再次启用后手动加入 |
| `{"action":"set_invite_only","enabled":true}` | 服主。立即限制新身份注册，已登记身份可继续登录 |
| `{"action":"create_invites","count":10,"valid_minutes":1440}` | 服主或管理员。每批 1–500 个，有效期 1–525600 分钟，全服最多 50000 个有效未用码 |

成功生成时，服务端仅向发起会话发送 `invites_created` 事件，字段 `request` 是请求 UUID，`codes` 是区分大小写的 16 位 ASCII 字母数字字符串数组，`expires_at` 是整批的 UTC Unix 秒时间戳。随后发送成功回执。客户端只接受当前管理会话对应的请求结果，切勿把原码写入日志、书签、持久化缓存或普通消息记录。CSV 为 UTF-8，列名为 `invite_code,expires_at_utc`，时间为 RFC 3339。清空界面不会撤销已生成的码。

首次登录在 `authenticate` 中增加可选字符串 `invite`，不填时省略。保留原有签名、密码和指纹验证。仅首次登记时校验并核销，已登记身份不消耗邀请码。密码错误、满员、注册限流或事务回滚均不消耗码。新身份主动提供了错误、过期或已用码时，即使允许自由注册也会被拒绝。未携带邀请码且要求邀请时提示补填。不要在重连、地址变化或身份切换时重放原码。

### WSS 客户端接入

1. `host:port` 仍使用 QUIC，缺省端口 32579。`wss://host:port` 仅使用 TCP，缺省端口 443。按含协议前缀的规范化地址区分书签和指纹，不自动降级到 QUIC。
2. 建立 TLS 1.3 后以 HTTP/1.1 升级至 `/pigeonchat`，原生客户端不发送 `Origin`。双向均使用二进制 WebSocket 消息，每条最多 16384 字节，按顺序拼成字节流。空消息表示单方向结束，文件校验回执可沿反向返回。浏览器原生 WebSocket API 无法直接使用这个握手。
3. 在上述字节流上建立独立的源站 TLS 1.3。控制 ALPN 为 `pigeonchat/ws/1`，独立文件 ALPN 为 `pigeonchat/files-tcp/1`。首次核对并固定内层源站证书 SHA-256 指纹。外层证书与内层不同时需通过域名与系统信任链验证。内层验证完成前不发送身份、密码或邀请码。
4. 身份挑战和签名格式与 QUIC 相同，使用内层 TLS exporter，label 为 `pigeonchat/1 identity`，context 为 `PigeonChat v1 identity proof`，输出 32 字节。WSS 接入总期限为 12 秒。不得改用外层代理连接的 exporter。
5. 内层控制连接按 1 字节类型、2 字节大端长度、1–16384 字节数据分块。类型 0 拼成原有四字节长度前缀 JSON 流，块边界可出现在帧内。类型 1 为单个原有语音包，最多 500 字节。类型 2 为关闭通知，首字节为关闭码，剩余为 UTF-8 原因。维持定期遥测及心跳，接收端等待下一块超时为 20 秒。TCP 队头阻塞会影响实时音频。
6. WSS 模式隐藏连接地址并禁用 P2P。中转与留存另开同地址的 WSS 和内层文件 TLS，复用原有票据、导出值、签名和文件流格式，不加控制分块。即使 `quic_only=false` 也不要探测独立 TCP 文件端口或连接 UDP。已配置的 R2 文件仍可按授权使用 HTTPS。

实现见[传输层](../crates/protocol/src/wire.rs)、[客户端接入](../crates/client-core/src/peer.rs)和[登录与切换测试](../apps/server/tests/flows/access.rs)。

## 在线人数与频道容量

- 每个 `snapshot.state` 增加 `max_sessions`，范围为 1–2147483647。缺少该字段时按 64 读取。不要按配置上限预分配成员列表。列表受频道可见性过滤，不能用列表长度判断全服是否已满。
- 仅服主可提交 `set_max_sessions`。请求示例如下，实际调用请生成新的 UUID。

```json
{
  "type": "request",
  "id": "a8e30501-677c-4bc2-ae83-b8231af10ec1",
  "command": {
    "action": "set_max_sessions",
    "max_sessions": 128
  }
}
```

- 按原有 `result.id` 关联请求。`error` 为 `null` 表示成功，失败时显示错误文本。改值会保存到数据库、写入审计并同步快照。重复保存相同值可以只收到成功回执。客户端应独立处理回执和快照，以快照更新显示值。
- 下调不踢人。达到或超过上限后，新的身份在登录时收到「服务器人数已满」。同一在线身份可替换旧连接，原连接断开。服主没有额外保留席位。停服恢复命令见[服务端手册](server.md#在线人数)。
- `Channel.capacity` 和 `save_channel.capacity` 使用 JSON 整数，Rust 端由 `u16` 扩为 `u32`，范围 0–2147483647。只有频道的 0 表示不单独限制人数，仍受全服上限约束。

## 接入、控制帧与快照

| 场景 | 客户端要求 |
| --- | --- |
| QUIC 建连 | 允许标准 QUIC Retry。服务端从接收连接开始给握手、首个双向流和认证共 8 秒，连接密码与邀请码应在发起连接前准备好 |
| 客户端上行 | `hello` 最多 4096 字节，`authenticate` 最多 8192 字节。认证后单个请求 JSON 最多 64 KiB，首字节到完整帧最多 8 秒，连接空闲不计入该时限 |
| 请求频率 | 每个会话每秒最多 40 个请求，持续约 64 KiB/s，突发额度 128 KiB，字节计费含长度前缀。超出硬限制会断开。修改、检索等操作另有频率与并发限制，繁忙时可收到错误回执 |
| 服务端下行 | 普通控制帧 JSON 上限 1 MiB。仅 `snapshot` 可放宽至 8 MiB。快照超过 1 MiB 时去除成员头像重编码，仍保留可见成员。不要将头像缺失回写成清空资料 |
| 状态同步 | 连续变化可合并为一份最新快照。使用完整状态替换本地视图，不依赖快照数量或每一步中间状态 |
| 语音 | 遵循频道 `voice_kbps` 和既有 20 ms 帧长。服务端允许可变码率短时波动，持续超额、发包过快或出口拥塞时会丢弃语音帧 |

握手被限流时可能只观察到连接超时。自动重连应退避并加入随机延迟。密码错误应先提示用户修正。写请求断线后先核对现状，避免重复提交。

## 文件与地址显示

- `Grant.quic_only=true` 也可能是服主主动关闭了文件 TCP。服务端文件传输应使用独立 QUIC 连接，不主动尝试该端口的 TCP，不占用语音连接。先收到传输授权再建连。
- 配置回源地址白名单后，`MemberConnectionInfo.client_address` 即使本人查询也可能缺失。按不可用显示。文件策略的 `lan` 和 `public` 均返回 `false`，禁止直连。按已开放的权限使用留存，一对一会话还可使用中转。
- 出口拥塞时文件可能暂停，保留现有任务并处理服务端的流控与续传事件。请勿用反复新建任务来恢复进度。

实现入口见 [协议定义](../crates/protocol/src/lib.rs)、[桌面端服务设置](../apps/desktop/src/subwindows/server_settings.rs) 和 [连接流程测试](../apps/server/tests/flows.rs)。
