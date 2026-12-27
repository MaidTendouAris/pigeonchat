# PigeonChat 文档

- [版本约定与兼容性](versioning.md)声明 0.2.0 起的版本号递增规则、前两位版本匹配与初期测试阶段策略。
- [快速开始](quickstart.md)适用于首次运行或本机联调。
- [频道与消息](messaging.md)介绍 v3 升级、权限、未读、保留期限、媒体和流量上限。
- [聊天媒体与离线成员](chat-media.md)说明服主配置、图片自动加载、音视频播放和离线留言。
- [客户端手册](client.md)覆盖通话、聊天、文件传输、界面动效和[游戏内覆盖](client.md#游戏内覆盖)。
- [桌面端更新](updates.md)说明自动检查、安装、回退和 GitHub Release 制作。
- [服务端升级与回退](server-updates.md)说明双端版本匹配、服主登录提醒、签名发布、维护工具和手动升级。
- [服务端手册](server.md)覆盖管理角色、配置和备份。
- [0.4.0 服务端接口交接](server-0.4.0-handoff.md)说明 QUIC 与 WSS、语音开关、邀请码、人数设置、快照大小和文件传输变化。
- [架构与协议](architecture.md)说明代码边界、身份验证、网络与音频。
- [桌面语音实测](voice-audit.md)记录 3 Mbps 出口下的多人通话、文字翻页、音频调度和频道码率选择。
- [语音优先与文件回退](voice-transport.md)记录端口、接收端增益、独立连接和 3 Mbps 模拟结果。
- [Cloudflare R2 对象存储](r2.md)介绍私有桶配置、容量预留、故障回退及恢复。
- [早期文件传输验收记录](file-transfer-verification.md)列出拆分文件连接前的测试和未验证场景。
- [桌面端验收修复](acceptance-fixes.md)记录 2026-12-19 报告的修复、验证与复测边界。
- [开发与验收](development.md)包含本机与真实设备的验证步骤，以及 [Windows 游戏内覆盖测试和 CPU 用量测量](development.md#windows-游戏内覆盖验收)。
- [路线图](roadmap.md)列出 TeamSpeak 3 功能对齐范围及待验收项目。
