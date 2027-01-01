# PigeonChat 文档

适用于 **[v0.7.1](releases/v0.7.1.md) · 协议 v3**。从 0.6.x 迁移时请先看[旧版过渡说明](versioning.md#从旧版过渡)。旧程序仍检查应用版本，这次需要协调更新客户端和服务端。

## 第一次使用

| 我想做什么 | 从这里开始 |
| --- | --- |
| 下载客户端、加入社区或在本机开服 | [快速开始](quickstart.md) · [正式版下载](https://github.com/MaidTendouAris/pigeonchat/releases/latest) |
| 调整麦克风与快捷键、共享应用声音 | [客户端手册](client.md) · [语音测试](client.md#语音测试) · [游戏内覆盖](client.md#游戏内覆盖) |
| 自定义颜色、动效和提示音 | [主题色与高级配色](client.md#主题色与高级配色) · [事件提示音](client.md#事件提示音) · [制作音效包](sound-packs.md) · [示例包](examples/SoftClick.pcsound) |
| 查找聊天记录、发附件或给离线成员留言 | [频道与消息](messaging.md) · [媒体与本地缓存](chat-media.md) · [收发文件](client.md#收发文件) |
| 配对机器人、连接 Agent 或部署常驻 Bot | [桌面端与 Linux CLI](bot-mcp.md) · [授权范围](bot-mcp.md#授权范围) |

## 开服与维护

- [服务端手册](server.md)介绍监听端口、[QUIC 与 WSS](server.md#传输与邀请)、邀请码、人数、权限和[备份](server.md#备份和恢复)。
- [语音与文件传输](voice-transport.md)说明码率选择、网络回退和带宽保护。另见[文件策略](server.md#文件传输)与 [R2 对象存储](r2.md)。
- 更新前先核对[版本约定](versioning.md)，再按需阅读[桌面端更新](updates.md)或[服务端升级与回退](server-updates.md)。

## 开发与发布

- [架构与协议](architecture.md)介绍工作区各组件和数据流。[客户端接入](protocol.md)列出握手、能力、消息和 Bot 的实现入口。
- [开发与验收](development.md)包含构建、自动化测试和实机步骤。[正式发布流程](updates.md#github-actions-正式发布)说明 Actions 构建、签名和发布。
- [历史归档](archive/README.md)收录旧版接口交接、设计规划和历次实测。[发布记录](archive/README.md#发布记录)按版本查阅。
