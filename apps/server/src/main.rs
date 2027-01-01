use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use pigeon_server::{Server, Settings, Store, console};
use std::{net::SocketAddr, path::PathBuf};

#[derive(Parser)]
#[command(
    name = "pigeon-server",
    version,
    about = "Self-hosted PigeonChat server"
)]
struct Args {
    /// Server data directory
    #[arg(long, global = true, default_value = "./data")]
    data: PathBuf,
    /// Address and port to listen on
    #[arg(long, default_value_t = SocketAddr::from(([0,0,0,0], pigeon_protocol::DEFAULT_PORT)))]
    bind: SocketAddr,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Print the server version, protocol and platform as JSON
    BuildInfo,
    /// Stop accepting logins and shut down when everyone disconnects
    Drain,
    /// Clear the maintenance flag to allow a restart
    Resume,
    /// Verify the database, certificate and startup using a disposable copy of a full backup
    CheckBackup,
    /// Create a consistent SQLite snapshot
    Backup { destination: PathBuf },
    /// Back up the database, configuration, certificate and stored attachments while stopped
    BackupFull { destination: PathBuf },
    /// Generate a new one-time token before ownership is claimed
    OwnerToken,
    /// Clear the server password while stopped
    ClearPassword,
    /// Set the concurrent session limit while stopped
    SetMaxSessions { limit: u32 },
    /// Set the text transport while stopped
    SetTextTransport {
        #[arg(value_parser=["quic","wss"])]
        mode: String,
    },
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    console::finish(run(console::parse()).await)
}

async fn run(args: Args) -> Result<()> {
    anyhow::ensure!(
        env!("CARGO_PKG_VERSION") == pigeon_protocol::APP_VERSION,
        "Server and protocol builds differ"
    );
    let database = args.data.join("community.sqlite3");
    match args.command {
        Some(Command::BuildInfo) => println!(
            "{}",
            serde_json::to_string(&pigeon_protocol::ServerBuild::local())?
        ),
        Some(Command::Drain) => {
            anyhow::ensure!(database.is_file(), "Server database not found");
            std::fs::File::create_new(args.data.join("maintenance.request"))
                .context("Could not create maintenance.request")?
                .sync_all()
                .context("Could not save maintenance.request")?;
            println!(
                "Maintenance requested. Waiting for all members to disconnect. Run 'resume' after the upgrade."
            );
        }
        Some(Command::Resume) => {
            std::fs::remove_file(args.data.join("maintenance.request"))
                .context("Could not remove maintenance.request")?;
            println!("Maintenance flag cleared. Restart the server if it has stopped.");
        }
        Some(Command::CheckBackup) => {
            let server = Server::open_backup_copy(&args.data)?;
            server.shutdown().await;
            println!("{}", server.fingerprint);
        }
        Some(Command::Backup { destination }) => {
            Store::backup(&database, &destination)?;
            println!(
                "Backup written to {}",
                console::ascii(destination.display())
            );
        }
        Some(Command::BackupFull { destination }) => Server::backup_full(&args.data, &destination)?,
        Some(Command::OwnerToken) => {
            std::fs::create_dir_all(&args.data)?;
            let settings = Settings::load(&args.data)?;
            let store = Store::open(&database, settings.history_days)?;
            println!("One-time owner token {}", store.reset_owner_token()?);
        }
        Some(Command::ClearPassword) => {
            Server::clear_password(&args.data)?;
            println!("Server password cleared.");
        }
        Some(Command::SetTextTransport { mode }) => {
            Server::set_text_transport(
                &args.data,
                if mode == "wss" {
                    pigeon_protocol::TextTransport::Wss
                } else {
                    pigeon_protocol::TextTransport::Quic
                },
            )?;
            println!("Text transport set to {mode}.");
        }
        Some(Command::SetMaxSessions { limit }) => {
            Server::set_max_sessions(&args.data, limit)?;
            println!("Concurrent session limit set to {limit}.");
        }
        None => {
            let server = Server::open(&args.data, args.bind)?;
            println!(
                "PigeonChat {} (protocol v{})",
                pigeon_protocol::APP_VERSION,
                pigeon_protocol::VERSION
            );
            let transport = if server.file_tcp_enabled() {
                "file transfers over TCP with a separate QUIC fallback"
            } else {
                "file transfers over a separate QUIC connection"
            };
            if server.is_wss() {
                println!(
                    "PigeonChat listening on wss://{} (TCP only, UDP disabled)",
                    server.local_addr()?
                );
            } else {
                println!(
                    "PigeonChat listening on {} (voice and control over UDP, {transport})",
                    server.local_addr()?
                );
            }
            println!("TLS SHA-256 fingerprint {}", server.fingerprint);
            let (limit, policy) = server.startup_limits();
            println!(
                "Session limit {limit}, outbound budget {} kbps, QUIC address validation {:?}",
                policy.egress_kbps, policy.retry
            );
            if policy.proxied() {
                println!(
                    "Origin access restricted. Proxy mode hides member addresses and disables direct file transfers."
                );
            } else if !server.is_wss() && !args.bind.ip().is_loopback() {
                eprintln!(
                    "Direct access enabled. Check firewall rules and upstream UDP/TCP protection. A standard web proxy cannot hide this server's origin address."
                );
            }
            if let Some(token) = &server.owner_token {
                println!("One-time owner token {token}");
            }
            tokio::select! {
                _ = server.serve() => {},
                result = tokio::signal::ctrl_c() => result?,
            }
            server.shutdown().await;
        }
    }
    Ok(())
}
