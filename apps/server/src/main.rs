use anyhow::Result;
use clap::{Parser, Subcommand};
use pigeon_server::{Server, Settings, Store};
use std::{net::SocketAddr, path::PathBuf};

#[derive(Parser)]
#[command(name = "pigeon-server", version, about = "PigeonChat 自托管服务器")]
struct Args {
    #[arg(long, global = true, default_value = "./data")]
    data: PathBuf,
    #[arg(long, default_value = "0.0.0.0:49000")]
    bind: SocketAddr,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// 创建一致的 SQLite 快照
    Backup { destination: PathBuf },
    /// 停服后备份数据库、配置、证书与已完成留存
    BackupFull { destination: PathBuf },
    /// 首次领取前重新生成服主令牌
    OwnerToken,
    /// 停服后从本机清除忘记的连接密码
    ClearPassword,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let database = args.data.join("community.sqlite3");
    match args.command {
        Some(Command::Backup { destination }) => {
            Store::backup(&database, &destination)?;
            println!("备份已写入 {}", destination.display());
        }
        Some(Command::BackupFull { destination }) => Server::backup_full(&args.data, &destination)?,
        Some(Command::OwnerToken) => {
            std::fs::create_dir_all(&args.data)?;
            let settings = Settings::load(&args.data)?;
            let store = Store::open(&database, settings.history_days)?;
            println!("一次性服主令牌 {}", store.reset_owner_token()?);
        }
        Some(Command::ClearPassword) => {
            Server::clear_password(&args.data)?;
            println!("服务器连接密码已清除");
        }
        None => {
            let server = Server::open(&args.data, args.bind)?;
            println!("PigeonChat 监听 {} (UDP)", server.local_addr()?);
            println!("TLS SHA-256 指纹 {}", server.fingerprint);
            if let Some(token) = &server.owner_token {
                println!("一次性服主令牌 {token}");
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
