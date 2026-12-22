//! Host-local maintenance only. No channel from the community to this program.
mod bundle;
mod maintenance;

use anyhow::{Context, Result, anyhow, ensure};
use clap::{Args, Parser, Subcommand};
use pigeon_protocol::{ServerBuild, ServerTarget};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Parser)]
#[command(version, about = "PigeonChat 服务端本机维护工具")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}
#[derive(Subcommand)]
enum Action {
    /// 查看当前服务端和 GitHub 最新正式版
    Check {
        #[arg(long)]
        server: PathBuf,
    },
    /// 下载并校验指定的最新正式版到新目录
    Stage {
        #[command(flatten)]
        trust: Trust,
        #[arg(long)]
        server: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// 离线预检签名、版本、目录和磁盘空间
    Plan(Upgrade),
    /// 排空并停服后执行备份、试启动和切换，保留维护标记
    Apply(Upgrade),
    /// 从可信的本机备份导出旧程序和数据到新目录，保留现场
    Rollback {
        #[arg(long)]
        backup: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// 仅供发布者离线生成签名密钥，输出公钥
    Keygen {
        #[arg(long)]
        key: PathBuf,
    },
    /// 仅供发布者打包可信构建
    Sign {
        #[arg(long)]
        server: PathBuf,
        #[arg(long)]
        key: PathBuf,
        /// 签署已在 Actions 验证的异平台资产，须提供独立核对的 SHA-256
        #[arg(long)]
        actions_sha256: Option<String>,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Args)]
struct Trust {
    /// 指定目标，例如 0.1.2
    #[arg(long)]
    version: String,
    /// 通过独立渠道核实的发布公钥（64 位十六进制）
    #[arg(long)]
    public_key: String,
}
#[derive(Args)]
struct Upgrade {
    #[command(flatten)]
    trust: Trust,
    #[arg(long)]
    server: PathBuf,
    #[arg(long)]
    data: PathBuf,
    #[arg(long)]
    stage: PathBuf,
    /// 尚不存在的完整备份目录
    #[arg(long)]
    backup: PathBuf,
}

fn local_asset() -> Result<&'static str> {
    ServerTarget::local()
        .asset()
        .context("当前平台不支持自动升级")
}

fn new_directory(path: &Path) -> Result<()> {
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(false)
        .create(path)
        .with_context(|| format!("请使用全新的目录 {}", path.display()))
}

fn run(binary: &Path, data: Option<&Path>, action: &str, dest: Option<&Path>) -> Result<Vec<u8>> {
    let mut command = Command::new(binary.canonicalize()?);
    if let Some(path) = data {
        command.arg("--data").arg(path);
    }
    let output = command
        .arg(action)
        .args(dest)
        .output()
        .with_context(|| format!("启动 {} 失败", binary.display()))?;
    ensure!(
        output.status.success(),
        "{action} 失败，{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn build_info(binary: &Path) -> Result<ServerBuild> {
    let build: ServerBuild = serde_json::from_slice(&run(binary, None, "build-info", None)?)?;
    ensure!(
        build.target == ServerTarget::local(),
        "程序与主机平台不匹配"
    );
    local_asset()?;
    Ok(build)
}

fn release_error(problem: pigeon_releases::Problem) -> anyhow::Error {
    use pigeon_releases::Problem;
    let reason = match problem {
        Problem::Unavailable => "GitHub 没有可读取的公开正式版，暂时无法判断是否有更新。",
        Problem::MissingServer => {
            "最新正式版缺少适用的服务端程序、签名清单或摘要，请查看发布说明。"
        }
        Problem::Network => "无法访问 GitHub，请检查网络后重试。",
        Problem::Limited => "GitHub 暂时限制了访问，请稍后重试。",
        Problem::Changed => "发布内容已变化，请重新检查版本。",
        Problem::Integrity => "下载文件长度或 SHA-256 不符，已停止更新。",
        Problem::Invalid => "无法识别 GitHub 发布信息。",
        Problem::Disk => "暂存失败，请检查目录权限和磁盘空间。",
        Problem::Launch | Problem::Restore => "切换程序失败，请检查当前版本及备份。",
    };
    anyhow!("{reason} {}", pigeon_releases::release_page(None))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    match Cli::parse().command {
        Action::Check { server } => {
            let current = build_info(&server)?;
            let release = pigeon_releases::latest_server(current.target)
                .await
                .map_err(release_error)?;
            let result = if release.is_newer_than(&current.release) {
                "可更新"
            } else {
                "没有更高版本"
            };
            println!(
                "当前 {} (v{}) · 最新 {} · {result}\n{}",
                current.release,
                current.protocol,
                release.tag,
                pigeon_releases::release_page(Some(&release))
            );
        }
        Action::Stage { trust, server, out } => {
            bundle::stage(&trust, &build_info(&server)?, &out).await?
        }
        Action::Plan(options) => maintenance::upgrade(options, false)?,
        Action::Apply(options) => maintenance::upgrade(options, true)?,
        Action::Rollback { backup, out } => maintenance::rollback(&backup, &out)?,
        Action::Keygen { key } => bundle::keygen(&key)?,
        Action::Sign {
            server,
            key,
            out,
            actions_sha256,
        } => bundle::sign(&server, &key, &out, actions_sha256.as_deref())?,
    }
    Ok(())
}
