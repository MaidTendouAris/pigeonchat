# 桌面端更新与发布

## 使用更新

PigeonChat 启动时会检查是否到期，首次运行立即检查。之后只要应用在运行，就会每 24 小时向 [GitHub 的最新正式版接口](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)查询一次。不需要连接社区服务器。服主登录后的服务端版本检查独立运行，见[服务端升级与回退](server-updates.md)。退出后没有常驻任务，关机或休眠期间错过的检查会在下次启动或唤醒后补做。

1. 发现较新版本时，主窗口顶部显示版本号。「查看更新」打开「设置 → 软件更新」，「明天再提醒」将本版提示推迟 24 小时。检查到另一版本时会重新提示。
2. 在设置页查看当前版本、协议版本、上次成功检查时间和 GitHub 发布页。可随时手动检查，也可以关闭自动检查。手动检查会刷新提示和检查时间。
3. **Windows x64** 有对应协议的独立桌面文件时，可以点击「下载更新」。下载期间可取消。应用不会自动下载、打断语音或替换同目录的服务端。弱网通话时建议等通话结束再下载。
4. 查看发布说明中的协议号。双方采用[新版本约定](versioning.md)后，协议号相同即可分别升级。旧版服务端可能仍限制可连接的客户端版本。校验完成后先保存草稿、结束通话并断开服务器，再点「安装并重启」。有正在处理的文件或身份备份时需先等待。未提交的草稿不会保留。普通退出会放弃本次暂存，重新启动后需重新下载。
5. 如果只有压缩包、缺少摘要、协议变化或平台不受支持，请从发布页核对平台与兼容说明。先退出客户端，再手动替换桌面程序。协议变化时请与服主约好升级时间。旧版本尚无更新功能的用户也需先手动安装一次。

## 失败与恢复

- GitHub 不可达、访问受限、没有可公开读取的正式版或标签不规范时，设置中会显示原因。自动检查在一小时后重试，保留最近一次成功的结果。404 可能表示尚未发布或仓库不可公开读取。
- 文件在当前程序所在目录暂存。权限不足、空间不足、文件被锁、下载不完整或校验不符会停止操作。更新器不请求管理员权限。可将便携版放在自己可写的目录中。
- 安装在后台再次核对文件，锁定原程序并确认启动后未被其他实例替换。随后将原程序改名为同目录的 `pigeon-desktop-previous-<随机标识>.bak`，再把暂存文件移到原路径。复验通过后创建新进程，旧进程退出。新版最多等待旧进程 15 秒。安装中请勿手动移动程序或同时启动另一个副本。
- 替换失败或系统拒绝创建新进程时尝试恢复原文件。**新进程启动后的崩溃、断电或恢复冲突需要手动回退**。关闭所有 PigeonChat 桌面窗口，保留故障文件，将最近一次可用的备份重命名为原桌面程序名后再启动。备份只包含二进制，确认稳定后可自行删除。该过程不会回退资料目录。
- 更新偏好、上次成功版本及检查时间保存在资料目录的 `desktop-updates.json`。默认位置为 `%LOCALAPPDATA%\PigeonChat`，支持 `PIGEONCHAT_PROFILE`。损坏的缓存会重新建立。查询只访问固定公开仓库，不上传聊天记录、服务器地址、身份或令牌。GitHub 可以看到请求来源和包含客户端版本的 User-Agent。

## 维护者发布流程

每次正式发布，工作区版本、Git 标签和实际编译的程序必须对应。先按[版本约定](versioning.md#发布版本与协议演进)判断是否需要提升协议号，再准备发布说明。发布说明需列出协议号、旧版客户端能否接入，以及必须协调升级的场景。

### GitHub Actions 正式发布

1. 更新工作区版本、锁文件和 `docs/releases/vX.Y.Z.md`，完成测试后推送到 `main`。在 Actions 的 Release 工作流选择 `main`、对应标签和 `build`。Windows x64 和 Linux x64 GNU 各自运行程序核对版本，Linux 还运行 Bot 社区集成测试，随后共同生成草稿。签名完成前保持主分支不变。
2. 从草稿下载两份独立服务端文件。对照本次构建的提交、两个平台的构建日志及 GitHub 的 SHA-256。仅使用可信源码在本机执行 `cargo build --locked -p pigeon-update`。按下面的示例分别签名，保留下载文件原名，每次使用新目录。该选项按文件名识别平台，只校验给定摘要，不执行下载的程序。核对输出公钥与 [release-key.pub](release-key.pub) 一致。
3. 仅将两份 `.update.json` 上传到同一草稿。保持相同标签和提交，再运行 Release 工作流的 `publish`。它会重新下载、核对所有资产与两份签名，然后公开为 Latest。私钥仅在本机使用。发布后应在旧版上实测检查、下载、校验及隔离目录安装。

当前 [Release 工作流](../.github/workflows/release.yml)与[打包脚本](../scripts/release.py)要求草稿包含 9 个文件。两份签名清单补齐后，正式版共有 11 个文件。

| 文件 | 内容 |
| --- | --- |
| `PigeonChat-Windows-x64-vX.Y.Z.zip`、`PigeonChat-Linux-x64-vX.Y.Z.tar.gz` | 平台程序、维护工具、文档和公钥。Windows 包含桌面端与示例音效包，Linux 包含无界面客户端 |
| `pigeon-desktop-windows-x64-p3.exe`、同名 `.sha256` | Windows 桌面更新。文件名的数字来自协议号 |
| 两份服务端、两份维护工具 | 分别面向 Windows x64 和 Linux x64 |
| `SHA256SUMS` | 上述 8 个文件的 SHA-256，不含它自身和后上传的签名清单 |
| 两份 `.update.json` | 对应两份独立服务端文件，见[发布契约](server-updates.md#发布契约) |

下列签名命令中的 `$linuxHash` 和 `$windowsHash` 是从两份构建日志独立核对的 64 位十六进制摘要，`$privateKey` 指向本机发布私钥。

```powershell
.\target\debug\pigeon-update.exe sign --server .\pigeon-server-linux-x64 --actions-sha256 $linuxHash --key $privateKey --out .\linux-signed
.\target\debug\pigeon-update.exe sign --server .\pigeon-server-windows-x64.exe --actions-sha256 $windowsHash --key $privateKey --out .\windows-signed
```

### 复用编译缓存

Release 工作流按运行器系统、架构和 Rust 工具链区分缓存。首次 `build` 在各平台成功后保存 Cargo 注册表和已编译的第三方依赖。后续发布可复用这些依赖，工作区程序仍从指定提交重新编译并核对版本。缓存失效或被回收时，常规发布会重新编译。产物、发布凭据和签名密钥不放入依赖缓存。

需要核对提速效果时，在同一提交和版本上选择 `check-cache`。它要求两个平台精确命中缓存，重新编译、打包并检查版本，不写缓存、不上传产物，也不创建或修改发布草稿。每个构建任务的摘要都会列出 Cargo 编译耗时和是否精确命中缓存。

### 单独准备 Windows 桌面更新包

1. 确认 `Cargo.toml` 的 `[workspace.package].version` 和锁文件已更新。单独的桌面脚本只准备下方两份 Windows 更新文件。完整正式版请使用上面的 Actions 流程。
2. 从该版本源码在 Windows x64 运行下方脚本。可省略 `-Tag`，会使用 `v` 加包版本。已缓存依赖时可加 `-Offline`。脚本检查 PE 架构，并调用产物的 `--version` 核对应用版本和协议号。它只构建本地文件，不会创建标签、推送或发布。

```powershell
.\scripts\prepare-desktop-release.ps1
```

3. 在 `target/release/github/vX.Y.Z/` 核对产物，使用自定义 Cargo 目标目录时按实际路径查找。当前协议 v3 对应以下文件。

| 文件 | 用途 |
| --- | --- |
| `pigeon-desktop-windows-x64-p3.exe` | 独立桌面端，必须保持此文件名。下一次协议变更时脚本会按新版本生成不同的 p 编号 |
| `pigeon-desktop-windows-x64-p3.exe.sha256` | 方便手动校验。应用使用 [GitHub API 提供的资产摘要](https://docs.github.com/en/rest/releases/assets#get-a-release-asset) |

4. 这两个文件仅用于桌面端更新。发布完整版本还需平台压缩包、服务端、维护工具、摘要和签名清单。
5. 用上一版在独立资料目录和可写程序目录手动检查，核对提示、下载和重启后的版本。复查旧版备份、原身份、书签、服务器指纹和同目录服务端文件，确认再次检查不再提示。对外发布前可在单独的测试仓库编译验证，须同步切换测试构建中的仓库常量。

## 实现与信任边界

- `apps/desktop/src/updates.rs` 管理 GPUI 状态、调度和本地缓存。以 UTC 秒计时，每分钟复核是否到期，在途任务不会重复触发。Tokio 处理网络和磁盘工作，UI 只在状态变化或显示进度时刷新。自动检查不读取聊天服务器给出的更新信息。
- `crates/releases/src/lib.rs` 从 `MaidTendouAris/pigeonchat` 的 `releases/latest` 读取至多 1 MiB 元数据，接受 `vX.Y.Z` 或 `X.Y.Z`，按 SemVer 优先级比较，忽略构建元数据，不取草稿或预发布版。只看 GitHub 的 Latest 标记，不扫描所有历史标签。
- 下载前再次请求公开元数据，核对标签、大小、摘要和协议对应的唯一资产。HTTPS 下载地址由固定仓库、已验证标签和固定文件名构造，重定向仅允许指定 GitHub 资产域。流式计算 SHA-256，最大 128 MiB。缺少可信摘要时只开放发布页。
- `updates/install.rs` 负责同目录替换和启动，`updates/ui.rs` 负责中英文交互。原版与新版之间直接创建进程，无需另装服务。没有跨文件原子事务或启动后健康探测。
- **信任根为 GitHub HTTPS 与该仓库的发布权限**。同一服务提供的摘要可发现内容损坏，无法独立抵御发布账号失陷。桌面端当前没有独立发布者签名，服务端采用独立签名清单。建议限制发布权限、保护发布标签和启用不可变发布。若要提高保障，可额外离线签署含版本、协议、平台、大小及摘要的清单，在已分发客户端内置验签公钥。

## 验证命令

```powershell
cargo test --locked -p pigeon-desktop updates::
cargo test --locked -p pigeon-releases tests::live_latest -- --ignored --exact --nocapture
```

第一项使用离线响应、临时目录、GPUI 测试窗口和测试程序副本。第二项访问真实公开 API，只测试查询，可区分成功和无公开正式版。它不下载和安装线上二进制。

### 预发布验证

正式发布工作流只接受稳定标签。测试预发布时，使用独立分支构建有预发布后缀的版本，例如 `v0.8.0-pre.1`。确保分支中桌面端包版本与标签一致。发布时标为预发布并关闭 Latest，详见 [GitHub CLI 发布参数](https://cli.github.com/manual/gh_release_create)。项目仓库采用 Git SHA-256 对象格式，构建机应支持该格式并核对检出的提交。再次运行 `live_latest`，正式版接口不应返回预发布版。

在 Windows x64 上从**自己审查过的构建任务日志**获取完整的 64 位十六进制 SHA-256。确认目标是支持 `--version` 的可信构建后，在 PowerShell 运行下列测试。将示例中的标签和摘要换为实际值。

```powershell
$env:PIGEONCHAT_TEST_TAG = 'v0.8.0-pre.1'
$env:PIGEONCHAT_TEST_SHA256 = '<构建任务输出的 SHA-256>'
cargo test --locked -p pigeon-desktop updates::github::tests::live_prerelease -- --ignored --exact --nocapture
```

只有测试程序提供这个入口。它直接读取该标签的元数据，确认正常检查逻辑拒绝它，再核对 GitHub 摘要和构建摘要。随后复用真实下载、校验、替换流程，在临时目录中启动新程序读取版本和协议，退出后清理临时目录。它不会启动音频、使用日常资料或覆盖真实安装目录。完整正式版上线后仍应验证一次实际窗口重启。

### 正式版升级验证

在 Windows x64 上用**上一版源码**执行下面的测试，替换版本标签和审核过的构建摘要。目标需为当前 Latest，且协议号与测试程序所用版本一致。

```powershell
$env:PIGEONCHAT_TEST_TAG = 'v0.7.1'
$env:PIGEONCHAT_TEST_SHA256 = '<目标桌面程序的 SHA-256>'
cargo test --locked -p pigeon-desktop updates::github::tests::live_stable -- --ignored --exact --nocapture
```

测试在临时目录执行下载、替换、版本检查。可用 `PIGEONCHAT_TEST_OLD_DESKTOP` 指定旧程序，测试只操作其副本。历史协议 v2 的测试记录见[早期验证](archive/verification/earlier-checks.md#桌面端更新)。
