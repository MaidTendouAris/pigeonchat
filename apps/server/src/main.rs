use anyhow::Result;
use clap::{Parser, Subcommand};
use pigeon_server::{Server, Settings, Store};
use std::{net::SocketAddr, path::PathBuf};

#[derive(Parser)]
#[command(name = "pigeon-server", version, about = "PigeonChat 自托管服务器")]
struct Args {
    #[arg(long, global = true, default_value = "./data")]
    data: PathBuf,
    #[arg(long, default_value_t = SocketAddr::from(([0,0,0,0], pigeon_protocol::DEFAULT_PORT)))]
    bind: SocketAddr,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// 输出包含协议和平台的 JSON 版本信息
    BuildInfo,
    /// 暂停新登录，在所有用户离开后停服
    Drain,
    /// 取消维护标记，允许重新启动
    Resume,
    /// 在一次性完整备份副本上检查数据库、证书和本地启动
    CheckBackup,
    /// 创建一致的 SQLite 快照
    Backup { destination: PathBuf },
    /// 停服后备份数据库、配置、证书与已完成留存
    BackupFull { destination: PathBuf },
    /// 首次领取前重新生成服主令牌
    OwnerToken,
    /// 停服后从本机清除忘记的连接密码
    ClearPassword,
    /// 停服后在主机上恢复或调整人数上限
    SetMaxSessions { limit: u32 },
    /// 停服后恢复文字传输入口
    SetTextTransport {
        #[arg(value_parser=["quic","wss"])]
        mode: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    anyhow::ensure!(
        env!("CARGO_PKG_VERSION") == pigeon_protocol::APP_VERSION,
        "Server and protocol builds differ"
    );
    let args = Args::parse();
    let database = args.data.join("community.sqlite3");
    match args.command {
        Some(Command::BuildInfo) => println!(
            "{}",
            serde_json::to_string(&pigeon_protocol::ServerBuild::local())?
        ),
        Some(Command::Drain) => {
            anyhow::ensure!(database.is_file(), "找不到服务器数据库");
            std::fs::File::create_new(args.data.join("maintenance.request"))?.sync_all()?;
            println!("已请求维护，等待所有成员退出。升级后请执行 resume。");
        }
        Some(Command::Resume) => {
            std::fs::remove_file(args.data.join("maintenance.request"))?;
            println!("维护标记已清除。已停服的实例需要重新启动。");
        }
        Some(Command::CheckBackup) => {
            let server = Server::open_backup_copy(&args.data)?;
            server.shutdown().await;
            println!("{}", server.fingerprint);
        }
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
        Some(Command::SetTextTransport { mode }) => {
            Server::set_text_transport(
                &args.data,
                if mode == "wss" {
                    pigeon_protocol::TextTransport::Wss
                } else {
                    pigeon_protocol::TextTransport::Quic
                },
            )?;
            println!("已设置文字传输入口 {mode}");
        }
        Some(Command::SetMaxSessions { limit }) => {
            Server::set_max_sessions(&args.data, limit)?;
            println!("服务器在线人数上限已更新为 {limit}");
        }
        None => {
            let server = Server::open(&args.data, args.bind)?;
            println!(
                "PigeonChat {} · 协议 v{}",
                pigeon_protocol::APP_VERSION,
                pigeon_protocol::VERSION
            );
            let transport = if server.file_tcp_enabled() {
                "TCP 文件，独立 QUIC 回退"
            } else {
                "独立 QUIC 文件"
            };
            if server.is_wss() {
                println!(
                    "PigeonChat 监听 wss://{} （仅 TCP，未开启 UDP）",
                    server.local_addr()?
                );
            } else {
                println!(
                    "PigeonChat 监听 {}（UDP 语音与控制，{transport}）",
                    server.local_addr()?
                );
            }
            println!("TLS SHA-256 指纹 {}", server.fingerprint);
            let (limit, policy) = server.startup_limits();
            println!(
                "在线人数上限 {limit}，应用出口预算 {} kbps，QUIC 地址验证 {:?}",
                policy.egress_kbps, policy.retry
            );
            if policy.proxied() {
                println!("已限制回源地址，代理模式下隐藏成员地址并关闭文件直连");
            } else if !server.is_wss() && !args.bind.ip().is_loopback() {
                eprintln!(
                    "当前为直接接入模式。请核对防火墙和上游 UDP/TCP 防护，普通网站代理无法隐藏此服务的源站地址。"
                );
            }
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
