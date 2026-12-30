# 服务端升级与协议兼容性

**从 v0.7.0 起，连接兼容性只按协议号判断，目前为 v3。** 从 0.6.x 过渡时仍需协调升级两端，见[新版本约定](versioning.md)。 服主在桌面端收到提醒，主机管理员在服务器本机执行维护。两者可以由同一个人担任。聊天连接没有改写服务端程序、停服或执行命令的权限。

已有 v1、v2 或缺少 `build-info` 的实例，第一次升级走[手动流程](#现有手动升级与回退)。先备份，再一起换到配套的 v3 程序。下文以协议 v3 的 `0.1.1 → 0.1.2` 为例。首次正式发布的公钥见 [release-key.pub](release-key.pub)，使用前请通过独立可信渠道核对。

## 登录、检查和提醒

1. QUIC 和 WSS 都先按原流程核对证书。客户端在 `Hello` 中发送协议号和应用版本。服务端仅在协议号匹配时发送 `Challenge`，其中包含服务端协议号、应用版本和平台。客户端复核协议号后才发送签名、密码或配对信息。
2. 协议号缺失或不同会阻止登录。协议号不同时显示双方协议号并停止自动重试。只要协议号相同，应用版本、预发布后缀、构建标识和平台差异均不影响版本检查。身份与权限仍由认证和授权决定。
3. 收到已认证的成员快照后，只有本人为 `Owner` 时由桌面端异步请求固定仓库 [GitHub Latest](https://github.com/MaidTendouAris/pigeonchat/releases/latest)。一次登录查询一次，首次领取服主权限也会触发。更新快照不重复检查，失去权限、断线或切服会丢弃旧结果，重新登录重新检查。管理员和普通成员不会触发服务端查询。
4. 桌面程序自己的 [24 小时检查](updates.md) 与服主登录检查独立。关闭桌面自动检查不影响服主检查。请求不会包含服务器地址、成员身份或凭据。社区服务器不需要连接 GitHub。网络错误、限流、无正式版、缺少平台资产仅显示状态，不阻断登录或语音。
5. 正式版按 SemVer 比较。只有对应服务端平台的程序和签名清单都存在且有可用的 GitHub 摘要，才作为候选。同系列的补丁版只更新客户端，服主不会收到服务端升级提醒。发现其他更高版本时，主窗口显示服务端横幅，消息中心提示查看协议要求。缺少应用版本或平台时可能无法判断更新。点击「知道了」可收起。在「当前服务器」的概览查看运行版本，服主可手动重新检查并打开发布说明。提示只确认发布元数据，签名由主机上的维护工具验证。

### 升级顺序

- 双方已采用新规则且协议号不变时，可分别更新。服务端维护前请先备份，重启后用现有客户端验证登录、消息、语音和附件，再开放给成员。
- 已发布的 v0.6.1 及更早版本仍可能检查应用版本。升级前请核对[旧版过渡方法](versioning.md#从旧版过渡)。如果旧端会拒绝目标版本，请协调两端升级时间。多个社区进度不同时，可保留适用的旧客户端副本，避免同时打开同一资料目录。
- 协议号改变时，请公告维护时间和目标协议，提前提供支持该协议的客户端。成员需保存草稿、结束通话并断开连接后再安装。

## 发布契约

同一提交、同一工作区版本、同一个正式标签 `vX.Y.Z`。在 [桌面端发布流程](updates.md#维护者发布流程) 的草稿中配齐下列资产，检查完毕再设为 Latest。预发布和草稿不进入常规更新通道。

| 平台 | 服务端资产 | 签名清单 |
| --- | --- | --- |
| Windows x64 | `pigeon-server-windows-x64.exe` | `pigeon-server-windows-x64.exe.update.json` |
| Linux x64 GNU | `pigeon-server-linux-x64` | `pigeon-server-linux-x64.update.json` |

维护工具 `pigeon-update` 由主机管理员预先从可信源码构建或通过独立可信渠道安装。发布者在受信任的构建机按目标平台编译。签名私钥由发布者保管，严禁放入仓库、构建产物或主机实例。以下命令示例假定程序在 PATH 中，Windows 也可使用 `.\pigeon-update.exe` 等完整路径。

```sh
cargo build --release --locked -p pigeon-server -p pigeon-update
# 仅在初次建立发布密钥时执行，私有目录须预先设置访问权限
pigeon-update keygen --key /private/pigeon-release.pk8
# 在各自平台上对已核实的本地构建执行，下方为 Linux 示例
pigeon-update sign --server ./target/release/pigeon-server --key /private/pigeon-release.pk8 --out ./publish-linux
```

- `keygen` 只创建新文件，输出 Ed25519 公钥。管理员通过独立渠道固定这串 64 位十六进制公钥。换钥需重新核实。不能信任同一个下载页面临时提供的公钥。签名命令会执行传入的服务端以取得 `build-info`，只能传入本机可信构建。
- `sign` 要求服务端与打包工具版本及平台一致，输出目录须不存在。将生成的程序和清单原样上传。签名消息使用 UTF-8 紧凑 JSON 数组，依次包含域标识 `MaidTendouAris/pigeonchat/server/v1`、构建信息（`protocol`、`release`、`target`）、字节数和 SHA-256 十六进制字符串。清单含这些构建字段及十六进制签名。程序上限 128 MiB，清单上限 8 KiB。
- 发布说明列明协议号、已验证的客户端版本、系统与运行库要求、迁移风险和回退限制。仅对可以从上一版备份正常启动的同协议版本提供工具升级路径。跨协议、特殊数据迁移、无签名或不支持的平台须按维护者说明手动升级。升级工具不会解析发布说明执行命令，也不会为迁移自动降级。

## 主机维护流程

本机示例使用 `./pigeon-server`、`./data` 和两个尚不存在的新目录。Windows PowerShell 请将程序路径换为 `.\pigeon-server.exe`，将 `$PUBLIC_KEY` 设为已核实的公钥。程序、暂存、备份均放在数据目录以外，父目录应仅允许受信任的管理员写入。备份包含 TLS 私钥和社区数据，务必控制读取权限。使用同一服务账户操作或在重启前恢复正确的程序权限与属主。

### 在线准备

```sh
pigeon-server build-info
pigeon-update check --server ./pigeon-server
pigeon-update stage --server ./pigeon-server --version 0.1.2 --public-key "$PUBLIC_KEY" --out ./stage-012
pigeon-update plan --server ./pigeon-server --data ./data --stage ./stage-012 --backup ./before-012 --version 0.1.2 --public-key "$PUBLIC_KEY"
```

- `check` 只查正式版。`stage` 要求指定的版本仍是最新正式版，重新读取元数据，按固定仓库和资产名称流式下载，校验长度、GitHub 摘要、签名、平台、版本和协议。只允许升级到更高版本。失败后使用全新的暂存目录重试。也可以在同平台的可信机器准备好这对文件再离线带到主机。
- `plan` 和 `apply` 离线重新验签。空间按两份数据目录、旧程序、新程序和 64 MiB 余量估算，另检查程序目录所在卷。估算可能因未完成上传、数据库变化或文件系统开销产生偏差。小主机应错开语音高峰和其他备份任务，不自动删除附件腾空间。

### 排空、备份与切换

暂停外部自动重启，记录原服务账户、工作目录、启动参数、版本和 TLS 指纹。确认大家已保存草稿、结束传输，服主本人也需要退出。

```sh
pigeon-server --data ./data drain
# 等原服务进程退出后再运行
pigeon-update apply --server ./pigeon-server --data ./data --stage ./stage-012 --backup ./before-012 --version 0.1.2 --public-key "$PUBLIC_KEY"
```

1. `drain` 写入 `maintenance.request`。运行中的服务端约每秒检查一次，进入维护后拒绝新登录，现有连接可继续使用，最后一人离开后服务端退出。它不踢人，也不会自动结束现有传输。有成员不离开时继续等待，或用 `resume` 取消维护。带维护标记时不能重新启动。
2. `apply` 必须取得实例 `update.lock` 并看到维护标记。服务端运行中、另一个维护工具占用、签名或版本检查失败时停止。一个程序文件只服务一个实例，多个实例请分别部署独立的程序副本。
3. 工具在原程序同一目录准备新文件，复验摘要和实际 `build-info`。保留旧程序，调用旧版 `backup-full` 生成 `before-012/data`，核对完成标记和证书，计算数据库、配置和 TLS 文件的摘要。
4. 新程序仅在临时备份副本执行 `check-backup`。它在常规清理前检查 SQLite、留存对象长度和 SHA-256，在回环地址试绑定随机 UDP 和 TCP 端口并加载社区，复核 TLS 指纹后退出。该命令会按常规启动处理副本，**切勿对生产数据或唯一备份执行**。试启动失败时旧程序仍在原位。
5. 通过后工具复核程序与维护标记，写入 `upgrade.json`，记录时间、版本、程序和数据摘要及 TLS 指纹，随后在同一目录替换并核验新文件摘要。切换后摘要异常时尝试恢复旧程序一次。维护标记仍在，禁止静默开放服务。

### 重启和验收

```sh
pigeon-server --data ./data resume
pigeon-server --data ./data --bind 0.0.0.0:32579
```

用原账户和原参数启动。已有系统服务时通过原管理器启动，不要重复启动控制台进程。核对版本、端口、TLS 指纹，使用协议兼容的客户端登录，检查身份、角色、频道、语音、消息和附件后恢复自动重启。试启动无法覆盖生产端口、防火墙、服务账户或真实通话。工具不接管 systemd 或 Windows 服务，也不在生产重启失败时擅自改写数据。

### 故障恢复

- 切换前失败且确认仍为原程序时，解决原因后换新备份目录重试，或 `resume` 并按原参数重启旧程序。中断或断电后先保持停服，核对实际 `build-info`、程序摘要、`upgrade.json` 和 `backup.complete`。有效记录表示备份已通过试启动，实际程序可能尚未切换。
- 新版本已接触生产数据或状态不明时，先停服并保护现场。以下命令从**可信本地备份**导出旧程序和同一时间点的数据到新目录，核验程序、数据库、配置及证书的摘要，拒绝覆盖已有目录。该记录用于检测意外损坏，请妥善保管。重新对导出数据的临时副本执行 `check-backup` 检查留存附件，在隔离环境完成验收。恢复快照会丢失备份之后的新增写入，必须由服主评估后才能切换。回退后请重新核对协议号及旧版的连接限制。

```sh
pigeon-update rollback --backup ./before-012 --out ./recovery-011
# 核对并确认旧实例已停止后，使用原绑定参数从恢复副本启动
./recovery-011/pigeon-server --data ./recovery-011/data --bind 0.0.0.0:32579
```

## 现有手动升级与回退

下面用 `pigeon-server` 表示当前可执行文件。Windows PowerShell 可改成 `.\pigeon-server.exe`，Linux 当前目录可用 `./pigeon-server`。路径和端口请按实际部署替换。

1. 从可信发布页获取匹配系统和架构的服务端文件，核对摘要和客户端协议。记录旧版 `--version`、工作目录、完整启动参数、运行账户和 TLS 指纹。先将新版放在独立目录，保留旧版。
2. 通知用户并等待传输结束。停止服务并确认没有其他实例自动重启。用**旧版**执行下方命令，备份目标必须是尚不存在的新目录。

```sh
pigeon-server --data ./data backup-full ./before-upgrade
```

3. 确认命令成功和 `before-upgrade/backup.complete` 存在。按[留存目录和备份](server.md#留存目录和备份)保护整份备份。备份包括配置、TLS 私钥、数据库与已完成留存，不包括未完成上传、在线分享或中转内容。
4. **只替换服务端二进制。** 先将原程序改名保留，再将新程序放到原位置。保留原权限，Linux 需具备执行权限。不要将整包覆盖到数据目录。在原工作目录用原参数和账户重启。核对 TLS 指纹、频道、权限、语音、消息和附件后再邀请用户返回。
5. 若升级失败，先停掉新版。数据可能发生变化时，保留现场，复制整份升级前备份到新的可写目录，以旧程序和 `--data` 指向该副本启动。勿混合不同时间点的数据库和附件。核对指纹与内容后再恢复对外服务。恢复旧快照会舍弃备份之后的更改。

## 回归验证

```sh
cargo test --locked -p pigeon-update -p pigeon-releases
cargo test --locked -p pigeon-server --test flows maintenance_keeps
cargo test --locked -p pigeon-protocol protocol
cargo test --locked -p pigeon-client challenge_requires_a_matching_protocol
cargo test --locked -p pigeon-server --test files version_gate
cargo test --locked -p pigeon-desktop owner_check_is_once
```

真实进程演练需要两个可信的同协议构建。将 `PIGEONCHAT_TEST_OLD_SERVER` 和 `PIGEONCHAT_TEST_NEW_SERVER` 设为旧版和当前版本的服务端完整路径，运行 `cargo test --locked --release -p pigeon-update --test upgrade -- --ignored --nocapture`。测试在临时目录生成独立密钥和社区，覆盖运行中拒绝切换、损坏包拒绝、排空、备份、试启动失败时保留旧程序、切换、重启、回退导出、损坏数据库拒绝及 TLS 身份保持。

Windows x64 上已用协议 v3 的临时 `0.1.0` 构建与本地 `0.1.1` 完成离线演练。临时旧构建由当前源码改版号生成，仅用于同协议测试，不能替代 v2 手动迁移验收。尚需在 Linux 实机、正式签名发布下载、真实服务管理器与生产数据规模下验证。
