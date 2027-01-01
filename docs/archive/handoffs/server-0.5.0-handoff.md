# PigeonChat 0.5.0 服务端接口交接（Android）

> [归档](../README.md) · 本文记录 0.5.0 发布时的接口与限制。当前源码按协议号校验兼容性，接入新版本时请参阅[版本约定](../../versioning.md)。

适配基线为 Android 0.4.1 和服务端 0.5.0。本文列出相对 [0.4.0 接入约定](server-0.4.0-handoff.md) 的增量。传输、身份签名、证书固定、语音、文件流及邀请登录沿用原实现。线协议仍为 **v3**。正式版握手同时要求 **0.5.x**，0.4.x 无法接入。版本不匹配时停止重连并提示升级。

## Android 接入顺序

1. 同步 [协议类型](../../../crates/protocol/src/lib.rs) 到 Android 的 `native/crates/protocol/src/lib.rs`。保留 Android 自有补丁及 Presence 解码用例，把原有 0.4.1 版本断言改为验证 0.5.x 兼容、拒绝 0.4.x。同步更新 `native/Cargo.toml` 工作区版本、锁文件、Gradle 的 versionName 和递增的 versionCode。握手的 `APP_VERSION` 来自 Rust 包版本，单改 APK 版本无效。保持 `hello.version=3`、`app_version="0.5.0"`、`tools=true` 和已有能力协商。
2. 先让 JNI 识别新增帧。旧的 Rust 枚举碰到未知的服务端帧可能导致断线。在 `native/src/lib.rs` 的 `LinkEvent::Control` 分支让 `MessageChanged` 和 `Message` 一样补入 `message._cache_tag`。该字段是桥接层生成的本地元数据，服务器不发送。使用 Rust 的 `Message::cache_tag()`，不要自行序列化 Kotlin JSON 计算。
3. 在 `app/src/main/java/chat/pigeon/android/ChatModel.kt` 处理快照、变更、检索与邀请库存。缓存、消息列表、引用摘要和已打开的搜索结果要一起刷新。0.4.x 的缓存标记可以丢弃，首次同步可传空 `known`。保留身份、证书、书签和偏好。切换服务器、身份、失去权限及断线时清除敏感的会话状态。
4. 再接管理页与富文本。Markdown 为客户端渲染约定，传输和存储保留原始文本。桌面主题、热键、托盘与自启动无新增服务端字段。

## 请求与事件

下例是完整请求。后续表格中的命令体均放入 `command`。每次请求生成独立 UUID。频道号、消息号、游标和 Unix 秒用 Kotlin Long，成员 ID 和 UUID 用字符串。示例中的 ID 需替换为真实会话数据。

```json
{"type":"request","id":"17f67af9-2210-47a5-9875-25c1daa05168","command":{"action":"change_message","channel":3,"message_id":52,"change":{"Edit":"周六 20:00 集合"}}}
```

- `type` 和 `action` 为小写下划线形式。**change 的对象键和 scope 的字符串保留首字母大写**。例如 `{"React":"👍"}` 和 `"Mentions"`。
- `{"type":"result","id":"17f67af9-2210-47a5-9875-25c1daa05168","error":null}` 表示成功。失败时 error 为可显示文本。数据帧与回执分开处理，允许事件先到。下文的 `message_changed`、`invite_inventory`、`search_results` 均无请求 UUID。对相同查询或列表串行请求，丢弃旧会话事件。写请求断线时先刷新，不自动重放。
- 在文字频道先发 `{"action":"sync_history","channel":3,"before":null,"known":[]}`，未协商增量同步时用 `history`。收到匹配的首屏 `history_delta` 或 `history` 后再允许消息交互、检索及 `{"action":"files","request":{"List":{"inbox":false,"before":null}}}`。文件列表取当前阅读频道，不携带频道号。保持 Android 的 `applyHistory → textReady → files.ensureChannelListed()` 顺序，包括重连进入默认频道、热缓存和空历史。勿提前并发列附件。增量响应还需核对 `request`。当前阅读的文字频道与语音 `state.room` 独立。

## 消息编辑、表情回应和置顶

所有含 Message 的帧均可带 `state`，包括 `message`、`history`、`history_delta`、`search_results` 和新事件 `message_changed`。缺省为 `{"edited":false,"pinned":false,"reactions":{}}`。服务端向当前正在阅读该频道且仍有权读取的会话推送完整消息，包括操作者。

```json
{"type":"message_changed","message":{"id":52,"client_id":"38437f92-4716-451e-9caa-63a8bf14de99","channel":3,"sender":"member-id","name":"鸽子","text":"周六 20:00 集合","sent_at":1798400000,"state":{"edited":true,"pinned":true,"reactions":{"member-id":"👍","another-id":"✅"}}}}
```

| change 值 | 服务端行为 |
| --- | --- |
| `{"Edit":"新正文"}` | 仅原作者且当前有发言权限。首尾去空白后 1 至 `state.chat.characters` 个 Unicode 码点，最高 2000。更新引用该消息的摘要，保留原时间和消息号 |
| `{"React":"👍"}` | 需发言权限。每个成员一个回应，重复点同一个取消，换一个覆盖。最多 256 人。可选 👍 👎 ❤️ 😂 🎉 😮 ✅ 👀，爱心保留变体选择符 |
| `{"Pin":true}` 或 `{"Pin":false}` | 管理员或服主。可置顶多条，仍受留存期限和条数限制 |

仅限当前打开、有权读取、尚未撤回且仍在留存期的文字频道消息。语音临时文字、私聊、离线留言和附件记录不支持这些操作。按服务器、身份、频道与消息号替换，核对 client_id，勿追加、增加未读、重播通知或强制滚到底部。reactions 是成员 ID 到单个表情的映射，展示时再分组计数。编辑后同步刷新同频道 `reply.id` 指向原消息的摘要（回车、换行、制表符替换为空格，去首尾空白，超过 120 个码点取前 120 个并追加 …），失效旧摘要缓存。原有 `message_recalled` 事件会清除正文、置顶和回应，客户端也需更新引用和检索结果。离开频道后重新拉历史核对，其他频道的搜索结果不会持续获得实时推送。

## 检索与提及

```json
{"action":"search_history","channel":3,"scope":"Server","query":"集合","before":null}
```

| scope | 允许范围 | query |
| --- | --- | --- |
| Channel（省略时默认） | 当前文字频道 | 1–80 个字符，需 `state.chat.search=true` |
| Server | 当前身份可读的全部文字频道 | 同上，匹配正文或发送时的昵称，ASCII 字母忽略大小写 |
| Mentions | 全部可读文字频道中提及自己的消息 | 必须发送空字符串，无需开启关键词搜索 |
| Pins | 当前文字频道的置顶消息 | 必须发送空字符串，无需开启关键词搜索 |

```json
{"type":"search_results","channel":3,"scope":"Mentions","query":"","before":null,"messages":[],"more":false}
```

- 需要 `hello.tools=true`。请求和响应的顶层 channel 是当前阅读频道。跨频道结果使用每条 `message.channel` 取实际来源。匹配当前会话、频道、scope、query 和 before 后再应用。切换频道时清空旧检索，点其他频道的结果需重新打开目标频道。
- 每页最多 20 条，服务端先取最新一页，页内按消息 ID 升序返回。more 为 true 时，下页 before 用本页最小消息 ID，严格小于该值。响应中的 before 是本次请求值。查询及回传前均校验权限，失败时清掉失效结果并允许重新检索。
- 提及按当前昵称精确匹配 `@昵称`、`＠昵称` 或重名消歧的 `@昵称#成员ID前8位`。改名后不回溯旧昵称，邮箱和网址中的 @ 不计。复用协议的 `mentions_user` 和 `mention_boundary`。不包含私聊、留言和语音临时文字。
- 富文本支持 **粗体**、行内代码、三反引号代码块、双竖线剧透和 HTTP(S) 链接，参考[桌面解析器](../../../apps/desktop/src/chat_text.rs)。编辑和复制保留原文。不要执行 HTML 或任意 URI。

## 邀请库存

管理员和服主可用。生成沿用 `create_invites` 和 `invites_created`。以下示例依次展示查询、返回和撤销。

```json
{"action":"list_invites","before":null}
```

```json
{"type":"invite_inventory","inventory":{"available":1,"redeemed":9,"items":[{"id":"0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF","suffix":"Ab12","expires":1798500000}],"next":null}}
```

```json
{"action":"revoke_invite","id":"0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF"}
```

每页最多 25 个有效未用码。下页 before 原样传回 `inventory.next`，null 表示结束。id 是 64 位十六进制标识，撤销需传完整值。suffix 仅为最后 4 个字符，升级前的旧码可能为空。expires 是 UTC Unix 秒，区别于生成事件的 expires_at。available 是全服当前有效未用数，redeemed 为累计成功兑换数，升级时用当时仍记录的受邀成员数初始化。撤销成功只向发起会话返回最新第一页，替换旧分页并清除相应的本地可复制条目。其他管理员需手动刷新。若码已用或失效，提示并刷新。库存无法恢复原码，禁止将明文写入日志、书签或普通缓存。登录失败时可在同一服务器表单保留输入供修改，切换目标或身份后清空。

## 服务器资料与留存

```json
{"action":"set_server_profile","profile":{"name":"周末小队","icon":"🕊️","welcome":"欢迎加入，集合时间见置顶。"}}
```

仅服主可写，三个字符串需要全部提交。去除首尾空白后名称 1–64 个码点，图标 0–8 个码点，均禁止控制字符。欢迎语 0–240 个码点，允许换行和制表符。用 Kotlin 的 codePointCount 计数。图标为文字或表情。成功后写入数据库并广播 `snapshot.state.profile`，形状与请求中的 profile 相同。`state.server` 同步返回名称，旧缓存缺 profile 时用它回退。欢迎语与公告分别保存。

服主提交 `configure_chat` 时沿用最新完整 `policy` 和 revision。读取 `snapshot.state.history_days`，大于 0 时 days 限制在 1 至 min(90, history_days)，超限会拒绝。为 0 时禁用文字频道和留言，days 仍须传合法正数，例如 1。旧配置读取时自动收紧。切勿用超限值显示保存成功。

## 联调验收

- 用 0.5.0 服务端与两个身份联测。确认 0.4.x 被拒绝，0.5.x 的 QUIC 和已配置的 WSS 登录、语音与文件不回退。默认大厅有旧图时，冷启动、带缓存重连和快速切换均能得到正确附件。
- 两端验证编辑、引用摘要、回应切换与取消、置顶、撤回、断线后再同步。普通成员不能编辑他人消息或置顶。重启服务端后确认消息状态和资料仍在。
- 用可读和隐藏频道验证四种 scope、翻页、同名成员和权限收回。关闭关键词搜索后仍可读取提及和置顶。
- 生成 26 个邀请码确认第二页。单独撤销一个、用新身份兑换另一个，刷新后核对库存和统计。普通成员请求库存应失败。
- 自动化参照 [社区权限和重启测试](../../../apps/server/tests/flows.rs) 中的 `community_actions_obey_channel_permissions_and_survive_restart` 和 [邀请及 WSS 测试](../../../apps/server/tests/flows/access.rs)。行为以 [命令处理](../../../apps/server/src/community.rs)、[查询与存储](../../../apps/server/src/store/interaction.rs) 及 [检索派发](../../../apps/server/src/lib.rs) 为准。
