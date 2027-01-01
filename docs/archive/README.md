# 历史归档

这里保留各阶段的设计、版本差异和测试结果，便于追溯决策和复现旧环境。当前用法请从[文档首页](../README.md)进入。旧文中的版本检查、默认值、测试结论以及待办事项仅适用于写作时的环境。

## 客户端与服务端交接

| 当时的版本 | 主要变化 |
| --- | --- |
| [0.6.0](handoffs/server-0.6.0-handoff.md) | Bot 身份、配对与授权，设备绑定与恢复 |
| [0.5.0](handoffs/server-0.5.0-handoff.md) | 消息状态、检索、邀请库存和 Android 接入增量 |
| [0.4.0](handoffs/server-0.4.0-handoff.md) | WSS、语音开关、邀请与容量 |

当前接入请阅读[协议 v3 客户端接入](../protocol.md)和[版本兼容性](../versioning.md)。

## 设计与规划

- [早期功能对齐路线图](plans/roadmap.md)
- [通用文件传输任务书](plans/file-transfer-handoff.md)
- [Bot、MCP 与无界面客户端规划](plans/bot-mcp-plan.md)

## 验收与实测

- [早期开发、音频与升级验证](verification/earlier-checks.md)
- [桌面端验收修复记录](verification/acceptance-fixes.md)
- [通用文件传输验收记录](verification/file-transfer-verification.md)
- [独立文件连接与语音优先测试](verification/voice-transport.md)
- [桌面语音、码率和文字翻页实测](verification/voice-audit.md)

## 发布记录

发布脚本按标签读取 `docs/releases/vX.Y.Z.md`，各版说明保留在原路径。文中的下载链接和版本要求对应当时的发布。

[0.7.1](../releases/v0.7.1.md) · [0.7.0](../releases/v0.7.0.md) · [0.6.1](../releases/v0.6.1.md) · [0.6.0](../releases/v0.6.0.md) · [0.5.1](../releases/v0.5.1.md) · [0.5.0](../releases/v0.5.0.md) · [0.4.0](../releases/v0.4.0.md) · [0.3.0](../releases/v0.3.0.md) · [0.2.1](../releases/v0.2.1.md) · [0.2.0](../releases/v0.2.0.md) · [0.1.3](../releases/v0.1.3.md) · [0.1.2](../releases/v0.1.2.md)
