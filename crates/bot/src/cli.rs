use super::*;
use pigeon_client::{ConnectError, Peer, normalize_address};
use std::io::{IsTerminal, Write};

fn prompt(label: &str) -> Result<String> {
    print!("{label} ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    ensure!(std::io::stdin().read_line(&mut line)? > 0, "输入已结束");
    Ok(line.trim().to_owned())
}
fn option<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|p| p[0] == key).map(|p| p[1].as_str())
}
pub fn pair_code() -> String {
    format!("{:08}", Uuid::new_v4().as_u128() % 100_000_000)
}
fn service(name: &str, action: &str) -> Result<()> {
    ensure!(cfg!(target_os = "linux"), "systemd 服务仅支持 Linux");
    let unit = format!("pigeonchat-{name}.service");
    let command = |args: &[&str]| -> Result<()> {
        ensure!(
            std::process::Command::new("systemctl")
                .arg("--user")
                .args(args)
                .status()?
                .success(),
            "请检查用户 systemd 会话或使用 -nogui 前台运行"
        );
        Ok(())
    };
    if action == "--install-service" {
        let exe = std::env::current_exe()?;
        let path = exe.to_str().context("invalid path")?;
        ensure!(
            path.chars()
                .all(|c| c.is_alphanumeric() || "._/- ".contains(c)),
            "请使用常规安装路径"
        );
        ensure!(
            std::env::var_os("PIGEONCHAT_PROFILE").is_none(),
            "自定义环境请手动配置 systemd"
        );
        let dir = dirs::config_dir()
            .context("config home")?
            .join("systemd/user");
        fs::create_dir_all(&dir)?;
        let body = format!(
            "[Unit]\nDescription=PigeonChat {name}\nAfter=network-online.target\n[Service]\nExecStart=\"{path}\" -nogui --profile {name}\nRestart=on-failure\nRestartPreventExitStatus=1\nRestartSec=10\nUMask=0077\nNoNewPrivileges=yes\n[Install]\nWantedBy=default.target\n"
        );
        save(&dir, &unit, body.as_bytes())?;
        command(&["daemon-reload"])?;
        command(&["enable", &unit])?;
        println!("已注册用户服务。请启用用户驻留以便注销后继续运行。");
        Ok(())
    } else {
        command(&[&action[2..], &unit])
    }
}
pub fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--version") {
        println!(
            "PigeonChat {} (protocol {})",
            env!("CARGO_PKG_VERSION"),
            VERSION
        );
        return Ok(());
    }
    if has("--help") {
        println!(
            "pigeonchat -nogui [--pair] [--profile NAME] [--address HOST] [--port N]\n--setup / --status / --test / --logs / --mcp-config [--issue NAME | --revoke NAME] [--client Codex] / --install-service / --start / --stop"
        );
        return Ok(());
    }
    let name = option(&args, "--profile").unwrap_or("default");
    let dir = profile_dir(name)?;
    for flag in ["--install-service", "--start", "--stop"] {
        if has(flag) {
            return service(name, flag);
        }
    }
    if has("--status") || has("--logs") {
        if has("--status") {
            let f = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(dir.join("run.lock"))?;
            if f.try_lock().is_ok() {
                println!("stopped");
                return Ok(());
            }
        }
        println!(
            "{}",
            fs::read_to_string(dir.join(if has("--logs") { "bot.log" } else { "status" }))
                .unwrap_or_else(|_| "waiting".into())
        );
        return Ok(());
    }
    let existing = if dir.join("bot.json").exists() {
        Some(Config::load(&dir)?)
    } else {
        None
    };
    if has("--test") {
        let c = existing.context("请先配对")?;
        let token = std::env::var("PIGEONCHAT_MCP_TOKEN").context("需要 PIGEONCHAT_MCP_TOKEN")?;
        ensure!(
            c.agents.iter().any(|a| a.digest == digest(&token)),
            "此配置档不接受该凭据"
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        println!("{}", rt.block_on(super::probe(c.port, token))?);
        return Ok(());
    }
    if has("--mcp-config") {
        let mut c = existing.context("请先配对")?;
        let client = option(&args, "--client").unwrap_or("Codex");
        println!("{}", c.template(client));
        if let Some(name) = option(&args, "--revoke") {
            c.agents.retain(|a| a.name != name);
            return c.save(&dir);
        }
        if let Some(name) = option(&args, "--issue") {
            let caps = option(&args, "--caps")
                .map(str::parse)
                .transpose()?
                .unwrap_or(if c.agents.is_empty() { CHAT } else { 0 });
            let channels = option(&args, "--channels")
                .map(|s| {
                    s.split(',')
                        .map(str::parse)
                        .collect::<Result<Vec<i64>, _>>()
                })
                .transpose()?
                .unwrap_or_default();
            let tools = option(&args, "--tools")
                .map(|s| s.split(',').map(str::to_owned).collect())
                .unwrap_or_default();
            let key = c.issue(name, caps, channels, tools)?;
            c.save(&dir)?;
            println!("仅显示一次，请存入 Agent 的 PIGEONCHAT_MCP_TOKEN 环境变量\n{key}");
        } else {
            for a in c.agents {
                println!(
                    "{}  capabilities={}  channels={:?}",
                    a.name, a.capabilities, a.channels
                )
            }
        }
        return Ok(());
    }
    if has("--setup")
        && !has("--pair")
        && let Some(mut c) = existing.clone()
    {
        println!("{} @ {}  MCP {}", c.label, c.address, c.port);
        let port = prompt("MCP 端口（回车保留）")?;
        if !port.is_empty() {
            c.port = port.parse()?;
        }
        let directory = prompt("文件交换目录（回车保留）")?;
        if !directory.is_empty() {
            let p = PathBuf::from(directory);
            ensure!(p.is_absolute() && p.is_dir(), "请选择已有绝对目录");
            c.directory = Some(p);
        }
        c.save(&dir)?;
        println!("已保存，重启生效。重新配对请用 --pair");
        return Ok(());
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut code = None;
    if has("--pair") || existing.is_none() {
        ensure!(
            has("--pair") || std::io::stdin().is_terminal(),
            "请先交互运行 -nogui --pair"
        );
        let raw = match option(&args, "--address") {
            Some(a) => a.to_owned(),
            None => prompt("社区地址（默认端口 32579）")?,
        };
        let address = normalize_address(&raw)?;
        let label = match option(&args, "--device") {
            Some(a) => a.to_owned(),
            None => prompt("设备名称")?,
        };
        let store = ProfileStore::open(dir.clone())?;
        let device = store.identity()?;
        let pin = match rt.block_on(Peer::connect(
            &address,
            &label,
            &device.clone().device(None),
            None,
        )) {
            Err(ConnectError::TrustRequired { fingerprint }) => fingerprint,
            Err(e) => return Err(e.into()),
            Ok(_) => bail!("未收到指纹提示"),
        };
        println!("请对照桌面端的服务器证书指纹\n{pin}");
        ensure!(
            prompt("确认一致？[y/N]")?.eq_ignore_ascii_case("y"),
            "配对取消"
        );
        let password = match std::env::var_os("CREDENTIALS_DIRECTORY") {
            Some(d) => fs::read_to_string(PathBuf::from(d).join("server-password"))?
                .trim_end()
                .to_string(),
            None => {
                #[cfg(unix)]
                let hide = std::io::stdin().is_terminal()
                    && std::process::Command::new("stty")
                        .arg("-echo")
                        .status()?
                        .success();
                let line = prompt("服务器密码（无则回车）");
                #[cfg(unix)]
                if hide {
                    let _ = std::process::Command::new("stty").arg("echo").status();
                    println!();
                }
                line?
            }
        };
        let c = Config {
            address: address.clone(),
            pin,
            label,
            port: option(&args, "--port")
                .map(str::parse)
                .transpose()?
                .unwrap_or(32580),
            agents: Vec::new(),
            directory: None,
        };
        store.save_server_passwords(&if password.is_empty()
            || std::env::var_os("CREDENTIALS_DIRECTORY").is_some()
        {
            Default::default()
        } else {
            [(address, password)].into_iter().collect()
        })?;
        c.save(&dir)?;
        let pair = pair_code();
        println!(
            "设备校验短码 {}    配对码 {}-{}（5 分钟）\n在桌面端「MCP 与机器人」确认。成功后另开终端运行 --mcp-config --issue Codex。",
            &device.fingerprint()[..12],
            &pair[..4],
            &pair[4..]
        );
        code = Some(pair);
    }
    println!(
        "MCP http://127.0.0.1:{}/mcp  ·  --status 查看状态",
        Config::load(&dir)?.port
    );
    rt.block_on(async {
        tokio::select! {result=super::run(dir,code)=>result,_=tokio::signal::ctrl_c()=>Ok(())}
    })
}
