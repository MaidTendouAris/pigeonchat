//! Host-local maintenance only. No channel from the community to this program.
mod bundle;
#[path = "../../console.rs"]
mod console;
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
#[command(version, about = "Local maintenance tool for the PigeonChat server")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Compare the installed server with the latest stable release on GitHub
    Check {
        #[arg(long)]
        server: PathBuf,
    },
    /// Download and verify the latest stable release in a new directory
    Stage {
        #[command(flatten)]
        trust: Trust,
        #[arg(long)]
        server: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Check signatures, versions, directories and disk space offline
    Plan(Upgrade),
    /// Back up, test and replace the drained and stopped server, keeping maintenance mode active
    Apply(Upgrade),
    /// Export the previous server and data from a trusted backup to a new directory
    Rollback {
        #[arg(long)]
        backup: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Generate an offline signing key and print its public key (publishers only)
    Keygen {
        #[arg(long)]
        key: PathBuf,
    },
    /// Package a trusted build (publishers only)
    Sign {
        #[arg(long)]
        server: PathBuf,
        #[arg(long)]
        key: PathBuf,
        /// Supply the independently verified SHA-256 of a cross-platform GitHub Actions build
        #[arg(long)]
        actions_sha256: Option<String>,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Args)]
struct Trust {
    /// Target version, for example 0.7.0
    #[arg(long)]
    version: String,
    /// Release public key verified independently (64 hexadecimal digits)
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
    /// Full backup directory to create (must not exist)
    #[arg(long)]
    backup: PathBuf,
}

fn free_space(path: &Path) -> Result<u64> {
    pigeon_protocol::files::free_space(path).map_err(|_| {
        anyhow!(
            "Could not query available disk space for {}",
            console::ascii(path.display())
        )
    })
}

fn local_asset() -> Result<&'static str> {
    ServerTarget::local()
        .asset()
        .context("Automated upgrades are unavailable on this platform")
}

fn new_directory(path: &Path) -> Result<()> {
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(false).create(path).with_context(|| {
        format!(
            "Could not create directory {}. Choose a new path.",
            path.display()
        )
    })
}

fn run(binary: &Path, data: Option<&Path>, action: &str, dest: Option<&Path>) -> Result<Vec<u8>> {
    let mut command = Command::new(
        binary
            .canonicalize()
            .with_context(|| format!("Could not locate server binary {}", binary.display()))?,
    );
    if let Some(path) = data {
        command.arg("--data").arg(path);
    }
    let output = command
        .arg(action)
        .args(dest)
        .output()
        .with_context(|| format!("Could not start {}", binary.display()))?;
    ensure!(
        output.status.success(),
        "Server command '{action}' failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn build_info(binary: &Path) -> Result<ServerBuild> {
    let build: ServerBuild = serde_json::from_slice(&run(binary, None, "build-info", None)?)?;
    ensure!(
        build.target == ServerTarget::local(),
        "The server binary does not match the host platform"
    );
    local_asset()?;
    Ok(build)
}

fn release_error(problem: pigeon_releases::Problem) -> anyhow::Error {
    use pigeon_releases::Problem;
    let reason = match problem {
        Problem::Unavailable => "Could not find a public stable release on GitHub.",
        Problem::MissingServer => {
            "The latest release lacks a matching server binary, signed manifest or checksum. Check the release notes."
        }
        Problem::Network => "Could not reach GitHub. Check your network and try again.",
        Problem::Limited => "GitHub rate limit reached. Try again later.",
        Problem::Changed => "The release has changed. Check for updates again.",
        Problem::Integrity => "Update stopped. Download size or SHA-256 mismatch.",
        Problem::Invalid => "Invalid GitHub release metadata.",
        Problem::Disk => "Staging failed. Check directory permissions and disk space.",
        Problem::Launch | Problem::Restore => {
            "Could not replace the server. Check the installed version and backup."
        }
    };
    anyhow!("{reason} {}", pigeon_releases::release_page(None))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    console::finish(execute(console::parse()).await)
}

async fn execute(cli: Cli) -> Result<()> {
    match cli.command {
        Action::Check { server } => {
            let current = build_info(&server)?;
            let release = pigeon_releases::latest_server(current.target)
                .await
                .map_err(release_error)?;
            let result = if release.is_newer_than(&current.release) {
                "Update available"
            } else {
                "No newer release"
            };
            println!(
                "Installed {} (protocol v{}) | Latest {} | {result}\n{}",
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
