use anyhow::{Context, Result, bail, ensure};
use pigeon_bot::Config;
use pigeon_client::{Identity, Peer, ProfileStore};
use pigeon_protocol::{bot::*, *};
use pigeon_server::Server;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

async fn command(peer: &mut Peer, cmd: impl Into<Command>) -> Result<Vec<Notice>> {
    let id = Uuid::new_v4();
    peer.request(id, cmd.into()).await?;
    let mut notices = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(6), peer.receive()).await?? {
            ServerFrame::Bot { notice } => notices.push(*notice),
            ServerFrame::Result { id: r, error } if r == id => {
                if let Some(e) = error {
                    bail!("{e}")
                }
                return Ok(notices);
            }
            _ => (),
        }
    }
}
struct Api {
    client: reqwest::Client,
    url: String,
    key: String,
}
impl Api {
    async fn approved(
        &self,
        owner: &mut Peer,
        name: &str,
        args: Value,
        expected: &str,
    ) -> Result<Value> {
        let review = async {
            loop {
                if let ServerFrame::Bot { notice } = owner.receive().await?
                    && let Notice::Approval { id, summary } = *notice
                {
                    ensure!(summary.contains(expected), "wrong request {summary}");
                    command(owner, Request::Review { id, approve: true }).await?;
                    return Ok::<_, anyhow::Error>(());
                }
            }
        };
        let (result, _) = tokio::try_join!(self.call(name, args), async {
            tokio::time::timeout(Duration::from_secs(8), review).await?
        })?;
        Ok(result)
    }
    async fn check_validation(&self, c: i64) -> Result<()> {
        for (tool, args, msg) in [
            ("list_channels", json!({"offset":-1}), "offset"),
            ("get_self", json!({"foo":"bar"}), "unexpected argument"),
            ("get_self", json!([]), "object"),
            (
                "subscribe_events",
                json!({"events":["totally.fake.event"]}),
                "invalid events",
            ),
            ("wait_for_events", json!({"timeout_ms":-1}), "timeout_ms"),
            (
                "set_member_role",
                json!({"member_id":"any","role":"owner"}),
                "guest, member, admin",
            ),
            (
                "send_image",
                json!({"channel_id":c,"filename":"test.txt"}),
                "expected image",
            ),
            (
                "list_attachments",
                json!({"channel_id":c,"before":123}),
                "before_id",
            ),
            (
                "remove_reaction",
                json!({"channel_id":c,"message_id":999999}),
                "消息已撤回或已过期",
            ),
            ("join_voice", json!({"channel_id":c}), "不是语音频道"),
        ] {
            let err = tokio::time::timeout(Duration::from_secs(2), self.call(tool, args))
                .await?
                .unwrap_err()
                .to_string();
            assert!(err.contains(msg), "{err}");
            if tool == "set_member_role" {
                assert!(!err.contains("owner"));
            }
        }
        for (body, code) in [
            ("{", -32700),
            (
                r#"{"jsonrpc":"2.0","method":"tools/call","id":7,"params":{}}"#,
                -32602,
            ),
            (r#"{"jsonrpc":"1.0","method":"tools/list","id":7}"#, -32600),
        ] {
            let result = self
                .client
                .post(&self.url)
                .bearer_auth(&self.key)
                .header("Content-Type", "application/json")
                .body(body)
                .send()
                .await?;
            assert_eq!(result.status(), 400);
            let json: Value = serde_json::from_slice(&result.bytes().await?)?;
            assert_eq!(json["error"]["code"], code);
            if code == -32602 {
                assert_eq!(json["id"], 7);
            }
        }
        Ok(())
    }
    async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let resp = self
            .client
            .post(&self.url)
            .bearer_auth(&self.key)
            .header("Content-Type", "application/json")
            .body(json!({"jsonrpc":"2.0","method":method,"params":params,"id":1}).to_string())
            .send()
            .await?
            .error_for_status()?;
        let result: Value = serde_json::from_slice(&resp.bytes().await?)?;
        ensure!(result["error"].is_null(), "{}", result["error"]);
        Ok(result["result"].clone())
    }
    async fn call(&self, name: &str, args: Value) -> Result<Value> {
        let res = self
            .rpc("tools/call", json!({"name":name,"arguments":args}))
            .await?;
        let raw = res["content"][0]["text"].as_str().context("missing text")?;
        ensure!(res["isError"] == false, "{name}: {raw}");
        Ok(serde_json::from_str(raw)?)
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn community() -> Result<()> {
    let root = tempfile::tempdir()?;
    let srv = Arc::new(Server::open(root.path(), "127.0.0.1:0".parse()?)?);
    let task = tokio::spawn({
        let s = srv.clone();
        async move { s.serve().await }
    });
    let addr = srv.local_addr()?.to_string();
    let pin = srv.fingerprint.clone();
    let user = Identity::generate()?;
    let (mut owner, s) = Peer::connect(&addr, "owner", &user, Some(&pin)).await?;
    let c = s
        .channels
        .iter()
        .find(|c| c.channel.text_only)
        .context("text")?
        .channel
        .id;
    let voice = s
        .channels
        .iter()
        .find(|c| !c.channel.text_only && !c.channel.category)
        .context("voice")?
        .channel
        .id;
    command(
        &mut owner,
        Command::ClaimOwner {
            token: srv.owner_token.clone().unwrap(),
        },
    )
    .await?;
    command(
        &mut owner,
        Request::Policy(Policy {
            enabled: true,
            capabilities: ALL,
            members: false,
        }),
    )
    .await?;
    command(
        &mut owner,
        Command::ConfigureChat {
            policy: ChatPolicy {
                text: true,
                search: true,
                voice: true,
                burst: 30,
                ..Default::default()
            },
        },
    )
    .await?;
    command(
        &mut owner,
        files::FileRequest::Configure {
            policy: Box::new(files::Policy {
                enabled: true,
                store: true,
                downloads: true,
                documents: true,
                ..Default::default()
            }),
            finish_existing: false,
        },
    )
    .await?;
    command(
        &mut owner,
        Command::History {
            channel: c,
            before: None,
        },
    )
    .await?;
    let work = tempfile::tempdir()?;
    let agent = ProfileStore::open(work.path().into())?.identity()?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let mut config = Config {
        address: addr.clone(),
        pin: pin.clone(),
        label: "test-device".into(),
        port,
        agents: vec![],
        directory: None,
    };
    let key = config.issue("test", ALL, vec![], vec![])?;
    let second = config.issue("second", ALL, vec![], vec![])?;
    let limited = config.issue("mentions", REPLY, vec![c], vec![])?;
    config.save(work.path())?;
    let code = pigeon_bot::cli::pair_code();
    let runtime = tokio::spawn(pigeon_bot::run(work.path().into(), Some(code.clone())));
    tokio::time::sleep(Duration::from_millis(450)).await;
    let preview = command(&mut owner, Request::Inspect { code: code.clone() }).await?;
    let Some(Notice::Preview(device)) = preview.first() else {
        bail!("missing device")
    };
    ensure!(
        command(
            &mut owner,
            Request::Inspect {
                code: "invalid".into()
            }
        )
        .await
        .is_err()
    );
    assert_eq!(device.fingerprint, agent.fingerprint());
    let grant = Grant {
        name: "helper".into(),
        channels: vec![c, voice],
        capabilities: ALL,
        avatar: None,
    };
    command(
        &mut owner,
        Request::Bind {
            device: device.clone(),
            code: Some(code.clone()),
            grant: grant.clone(),
            replace: None,
        },
    )
    .await?;
    ensure!(
        command(&mut owner, Request::Inspect { code })
            .await
            .is_err(),
        "pair code reused"
    );
    let api = Api {
        client: reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()?,
        url: format!("http://127.0.0.1:{port}/mcp"),
        key,
    };
    let limited = Api {
        client: api.client.clone(),
        url: api.url.clone(),
        key: limited,
    };
    tokio::time::sleep(Duration::from_millis(350)).await;
    if runtime.is_finished() {
        bail!("early exit {:?}", runtime.await?)
    }
    let tools = api.rpc("tools/list", json!({})).await?;
    ensure!(tools["tools"].as_array().unwrap().len() == 59, "tool count");
    let second = Api {
        client: api.client.clone(),
        url: api.url.clone(),
        key: second,
    };
    second
        .call("subscribe_events", json!({"events":["message.recalled"]}))
        .await?;
    second.check_validation(c).await?;
    let channels = api.call("list_channels", json!({})).await?;
    for room in channels["items"].as_array().unwrap() {
        let ch = room["id"].as_i64().unwrap();
        assert_eq!(room["chat"], ch == c);
        assert_eq!(room["reply"], ch == c);
        assert_eq!(room["join"], ch == voice);
        let perms = api
            .call("get_permissions", json!({"channel_id":ch}))
            .await?;
        assert_eq!(&perms["items"][0], room);
        assert_eq!(
            api.call("get_voice_members", json!({"channel_id":ch}))
                .await?["items"],
            json!([])
        );
    }
    ensure!(limited.call("list_bans", json!({})).await.is_err());
    assert!(
        limited
            .call("get_messages", json!({"channel_id":c}))
            .await
            .is_err()
    );
    assert!(
        limited
            .call("send_message", json!({"channel_id":c,"text":"no"}))
            .await
            .is_err()
    );
    let me = api.call("get_self", json!({})).await?;
    let from_web = api
        .client
        .post(&api.url)
        .header("Origin", "https://untrusted.invalid")
        .bearer_auth(&api.key)
        .send()
        .await?;
    ensure!(from_web.status() == 403);
    ensure!(api.client.post(&api.url).send().await?.status() == 401);
    let id = me["bot"]["id"].as_str().unwrap();
    assert!(is_bot(id));
    ensure!(
        limited
            .call("get_channel", json!({"channel_id":voice}))
            .await
            .is_err()
    );
    ensure!(
        api.call("get_channel", json!({"channel_id":123456}))
            .await
            .is_err()
    );
    api.call("subscribe_events", json!({})).await?;
    limited.call("subscribe_events", json!({})).await?;
    command(
        &mut owner,
        Command::Say {
            channel: c,
            text: "@helper plain text".into(),
            reply_to: None,
        },
    )
    .await?;
    command(
        &mut owner,
        Command::Mention {
            channel: c,
            text: "@helper test".into(),
            reply_to: None,
            members: vec![id.into()],
        },
    )
    .await?;
    let ev = limited
        .call("wait_for_events", json!({"timeout_ms":3000}))
        .await?;
    ensure!(ev["events"].as_array().unwrap().len() == 1, "{ev}");
    let mid = ev["events"][0]["message_id"].as_i64().unwrap();
    let independent = api.call("get_events", json!({})).await?;
    assert_eq!(ev["events"], independent["events"]);
    assert!(
        limited.call("get_events", json!({})).await?["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let msg = json!({"channel_id":c,"message_id":mid,"text":"reply","request_id":Uuid::new_v4()});
    let sent = limited.call("reply_message", msg.clone()).await?;
    assert_eq!(sent, limited.call("reply_message", msg).await?);
    let history = api.call("get_messages", json!({"channel_id":c})).await?;
    ensure!(
        history["messages"].as_array().unwrap().len() == 3,
        "bad history"
    );
    assert!(!history.to_string().contains(&user.fingerprint()));
    eprintln!("paired, tools=59, mention and reply dedup OK");
    if std::env::var_os("PC_CODEX_TEST").is_some() {
        let mut child = std::process::Command::new("python")
            .arg("../../scripts/test-bot-codex.py")
            .arg(port.to_string())
            .arg(c.to_string())
            .env("PIGEONCHAT_MCP_TOKEN", &limited.key)
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let reader = tokio::task::spawn_blocking(move || {
            use std::io::BufRead;
            std::io::BufReader::new(stdout).lines().next()
        });
        let line = tokio::time::timeout(Duration::from_secs(60), reader)
            .await??
            .context("Codex did not subscribe")??;
        ensure!(line == "READY", "{line}");
        command(
            &mut owner,
            Command::Mention {
                channel: c,
                text: "@helper codex-check".into(),
                reply_to: None,
                members: vec![id.into()],
            },
        )
        .await?;
        let output = tokio::task::spawn_blocking(move || child.wait()).await??;
        ensure!(output.success(), "Codex app-server test failed");
        let history = api.call("get_messages", json!({"channel_id":c})).await?;
        ensure!(
            history["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["sender"] == id
                    && m["text"] == "Codex MCP verified"
                    && m["reply"]["id"].is_number()),
            "reply not delivered"
        );
        eprintln!("Codex reply verified in actual community history");
    }
    tokio::time::sleep(Duration::from_millis(1050)).await;
    let post = sent["message_id"].as_i64().context("published post ID")?;
    api.call(
        "edit_message",
        json!({"channel_id":c,"message_id":post,"text":"edited reply"}),
    )
    .await?;
    api.call(
        "add_reaction",
        json!({"channel_id":c,"message_id":mid,"emoji":"👍"}),
    )
    .await?;
    api.call("remove_reaction", json!({"channel_id":c,"message_id":mid}))
        .await?;
    let found = api
        .call("search_messages", json!({"channel_id":c,"query":"edited"}))
        .await?;
    ensure!(
        found["messages"].as_array().is_some_and(|p| !p.is_empty()),
        "empty search"
    );
    api.approved(
        &mut owner,
        "pin_message",
        json!({"channel_id":c,"message_id":mid}),
        "Pin",
    )
    .await?;
    let pins = api
        .call("get_pinned_messages", json!({"channel_id":c}))
        .await?;
    ensure!(pins["messages"][0]["id"] == mid);
    api.call("recall_message", json!({"channel_id":c,"message_id":post}))
        .await?;
    assert_eq!(
        second.call("get_events", json!({})).await?["events"],
        json!([])
    );
    command(
        &mut owner,
        Command::RecallMessage {
            channel: c,
            message_id: mid,
        },
    )
    .await?;
    let recall = second
        .call("wait_for_events", json!({"timeout_ms":2000}))
        .await?;
    assert_eq!(recall["events"][0]["message_id"], mid);
    assert_eq!(recall["events"].as_array().unwrap().len(), 1);
    eprintln!("edit, reactions, search, human approval, pins and recall OK");
    let exchange = work.path().join("exchange");
    std::fs::create_dir_all(&exchange)?;
    std::fs::write(exchange.join("sample.txt"), "pigeon transfer check")?;
    let upload = api
        .call(
            "upload_file",
            json!({"channel_id":c,"filename":"sample.txt"}),
        )
        .await?;
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let detail = api
            .call("get_transfer_status", json!({"file_id":upload["file_id"]}))
            .await?;
        ensure!(detail["failed"] != true, "transfer failed");
        if detail["ended"] == true || detail["failed"] == true {
            break;
        }
    }
    let page = api
        .call("list_attachments", json!({"channel_id":c}))
        .await?;
    ensure!(
        page["cards"][0]["file"]["id"] == upload["file_id"],
        "missing upload {page}"
    );
    let (files, invites, search) = tokio::try_join!(
        second.call(
            "list_attachments",
            json!({"channel_id":c,"before":1,"before_id":upload["file_id"]})
        ),
        api.call("list_invites", json!({})),
        second.call(
            "search_messages",
            json!({"channel_id":c,"query":"plain text"})
        )
    )?;
    assert_eq!(files["cards"], json!([]));
    assert!(invites["items"].is_array());
    assert!(
        search["messages"][0]["text"]
            .as_str()
            .unwrap()
            .contains("plain text")
    );
    let info = json!({"channel_id":c,"file_id":upload["file_id"]});
    ensure!(
        second
            .call("get_attachment_info", info.clone())
            .await
            .is_err()
    );
    assert_eq!(
        api.call("get_attachment_info", info).await?["file"]["id"],
        upload["file_id"]
    );
    api.call(
        "download_attachment",
        json!({"channel_id":c,"file_id":upload["file_id"],"filename":"received.txt"}),
    )
    .await?;
    for _ in 0..30 {
        if exchange.join("received.txt").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    ensure!(std::fs::read(exchange.join("received.txt"))? == b"pigeon transfer check");
    assert!(
        api.call(
            "upload_file",
            json!({"channel_id":c,"filename":"../bot.json"})
        )
        .await
        .is_err()
    );
    eprintln!("attachment upload, download and directory confinement OK");
    api.call("join_voice", json!({"channel_id":voice})).await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let members = api
        .call("get_voice_members", json!({"channel_id":voice}))
        .await?;
    assert_eq!(members["items"].as_array().unwrap().len(), 1);
    assert_eq!(members["items"][0]["id"], id);
    let mut wav =
        b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data"
            .to_vec();
    wav[4..8].copy_from_slice(&192036u32.to_le_bytes());
    wav.extend_from_slice(&192000u32.to_le_bytes());
    wav.resize(192044, 0);
    std::fs::write(exchange.join("clip.wav"), wav)?;
    let playing = api
        .call("play_audio", json!({"filename":"clip.wav"}))
        .await?;
    let res = api
        .client
        .post(api.url.replace("/mcp", "/audio"))
        .bearer_auth(&api.key)
        .header("x-pigeon-stream", playing["stream_id"].as_str().unwrap())
        .body(vec![0u8; 1920])
        .send()
        .await?;
    assert_eq!(res.status(), 409);
    api.call("stop_audio", json!({})).await?;
    let stream = api.call("open_audio_output", json!({})).await?;
    let pcm = api
        .client
        .post(api.url.replace("/mcp", "/audio"))
        .header("x-pigeon-stream", stream["stream_id"].as_str().unwrap())
        .bearer_auth(&api.key)
        .body(vec![0u8; 1920])
        .send()
        .await?;
    ensure!(pcm.status().is_success(), "PCM output failed");
    api.call(
        "close_audio_stream",
        json!({"stream_id":stream["stream_id"]}),
    )
    .await?;
    let join = Uuid::new_v4();
    owner
        .request(join, Command::Join { channel: voice })
        .await?;
    let epoch = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match owner.receive().await? {
                ServerFrame::Snapshot { state } if state.room == Some(voice) => {
                    break Ok::<_, anyhow::Error>(state.epoch);
                }
                ServerFrame::Result { id, error: Some(e) } if id == join => bail!("{e}"),
                _ => (),
            }
        }
    })
    .await??;
    let input = api.call("open_audio_input", json!({})).await?;
    let read = || {
        api.client
            .post(api.url.replace("/mcp", "/audio"))
            .header("x-pigeon-stream", input["stream_id"].as_str().unwrap())
            .bearer_auth(&api.key)
            .send()
    };
    let mut encoder = opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip)?;
    let opus = encoder.encode_vec(&[35i16; 960], 1200)?;
    for (n, allow) in [false, true, false].into_iter().enumerate() {
        if n > 0 {
            command(
                &mut owner,
                Request::Consent {
                    bot: id.into(),
                    enabled: allow,
                },
            )
            .await?;
        }
        owner.connection.send_datagram(
            Voice {
                epoch,
                speaker: 0,
                sequence: n as u32 + 1,
                opus: opus.clone().into(),
            }
            .encode(),
        )?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let pcm = read().await?;
        if n == 2 && pcm.status().is_client_error() {
            continue;
        }
        ensure!(
            pcm.status().is_success() && pcm.bytes().await?.len() == if allow { 1920 } else { 0 },
            "unexpected consent behavior at step {n}"
        );
    }
    eprintln!("voice received only with speaker consent");
    api.call("leave_voice", json!({})).await?;
    ensure!(
        read().await?.status().is_client_error(),
        "old audio handle survived leave"
    );
    let banned = Identity::generate()?;
    let (_guest, _) = Peer::connect(&addr, "guest", &banned, Some(&pin)).await?;
    command(
        &mut owner,
        Command::Ban {
            member: banned.fingerprint(),
            reason: "test".into(),
        },
    )
    .await?;
    let bans = api.call("list_bans", json!({})).await?;
    let handle = bans["items"][0]["member_id"]
        .as_str()
        .context("missing ban")?;
    assert_eq!(handle, member_handle(id, &banned.fingerprint()));
    assert!(!bans.to_string().contains(&banned.fingerprint()));
    api.approved(
        &mut owner,
        "unban_member",
        json!({"member_id":handle}),
        handle,
    )
    .await?;
    assert_eq!(api.call("list_bans", json!({})).await?["items"], json!([]));
    let busy = api
        .approved(
            &mut owner,
            "update_channel",
            json!({"channel_id":voice,"text_only":true}),
            "text_only",
        )
        .await
        .unwrap_err();
    assert!(busy.to_string().contains("仍有成员正在使用"));
    command(&mut owner, Command::LeaveVoice).await?;
    for text_only in [true, false] {
        api.approved(
            &mut owner,
            "update_channel",
            json!({"channel_id":voice,"text_only":text_only}),
            "text_only",
        )
        .await?;
        let room = api.call("get_channel", json!({"channel_id":voice})).await?;
        assert_eq!(room["items"][0]["text"], text_only);
    }
    command(
        &mut owner,
        Request::Update(Grant {
            capabilities: CHAT,
            ..grant
        }),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        api.call("get_messages", json!({"channel_id":c}))
            .await
            .is_err()
    );
    command(&mut owner, Request::Unlink).await?;
    let _ = tokio::time::timeout(Duration::from_secs(4), runtime).await??;
    command(&mut owner, Request::Status).await?;
    task.abort();
    srv.shutdown().await;
    Ok(())
}

struct Running(std::process::Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cli_pair_persist_and_revoke_over_wss() -> Result<()> {
    use std::io::{BufRead, Write};
    let root = tempfile::tempdir()?;
    let bind = "127.0.0.1:0".parse()?;
    let token = Server::open(root.path(), bind)?
        .owner_token
        .context("new root")?;
    Server::set_text_transport(root.path(), TextTransport::Wss)?;
    let srv = Arc::new(Server::open(root.path(), bind)?);
    let task = tokio::spawn({
        let s = srv.clone();
        async move { s.serve().await }
    });
    let addr = format!("wss://{}", srv.local_addr()?);
    let pin = srv.fingerprint.clone();
    let user = Identity::generate()?;
    let (mut owner, s) = Peer::connect(&addr, "owner", &user, Some(&pin)).await?;
    let c = s
        .channels
        .iter()
        .find(|v| v.channel.text_only)
        .unwrap()
        .channel
        .id;
    command(&mut owner, Command::ClaimOwner { token }).await?;
    command(
        &mut owner,
        Request::Policy(Policy {
            enabled: true,
            capabilities: ALL,
            members: false,
        }),
    )
    .await?;
    let work = tempfile::tempdir()?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let cli = || {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_pigeonchat"));
        cmd.env("PIGEONCHAT_PROFILE", work.path())
            .env_remove("CREDENTIALS_DIRECTORY");
        cmd
    };
    let mut child = Running(
        cli()
            .args([
                "-nogui",
                "--pair",
                "--address",
                &addr,
                "--device",
                "CLI",
                "--port",
                &port.to_string(),
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()?,
    );
    child.0.stdin.take().unwrap().write_all(b"y\n\n")?;
    let reader = child.0.stdout.take().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut tx = Some(tx);
        for line in std::io::BufReader::new(reader)
            .lines()
            .map_while(Result::ok)
        {
            if let Some((_, code)) = line.split_once("配对码 ")
                && let Some(out) = tx.take()
            {
                let _ = out.send(
                    code.chars()
                        .take(9)
                        .filter(char::is_ascii_digit)
                        .collect::<String>(),
                );
            }
        }
    });
    let code = tokio::time::timeout(Duration::from_secs(12), rx).await??;
    tokio::time::sleep(Duration::from_millis(450)).await;
    let preview = command(&mut owner, Request::Inspect { code: code.clone() }).await?;
    let Some(Notice::Preview(device)) = preview.first() else {
        bail!("missing CLI device")
    };
    command(
        &mut owner,
        Request::Bind {
            device: device.clone(),
            code: Some(code),
            grant: Grant {
                name: "CLI".into(),
                capabilities: CHAT,
                channels: vec![c],
                avatar: None,
            },
            replace: None,
        },
    )
    .await?;
    let output = cli()
        .args(["--mcp-config", "--issue", "my_agent"])
        .output()?;
    let key = String::from_utf8(output.stdout)?
        .lines()
        .find(|l| l.starts_with("pc_"))
        .context("credential not issued")?
        .to_string();
    let api = Api {
        client: reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?,
        url: format!("http://127.0.0.1:{port}/mcp"),
        key,
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let me = api.call("get_self", json!({})).await?;
    ensure!(
        cli()
            .env("PIGEONCHAT_MCP_TOKEN", &api.key)
            .arg("--test")
            .output()?
            .status
            .success()
    );
    drop(owner);
    drop(child);
    tokio::time::sleep(Duration::from_millis(450)).await;
    let mut restarted = Running(cli().arg("-nogui").spawn()?);
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert_eq!(me, api.call("get_self", json!({})).await?);
    let status = String::from_utf8(cli().arg("--status").output()?.stdout)?;
    ensure!(status.contains("community=online"), "{status}");
    let unchanged = api.call("subscribe_events", json!({"events":[]})).await?;
    let bind = srv.local_addr()?;
    srv.shutdown().await;
    task.await?;
    drop(srv);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let srv = Arc::new(Server::open(root.path(), bind)?);
    let task = tokio::spawn({
        let s = srv.clone();
        async move { s.serve().await }
    });
    let mut online = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Ok(identity) = api.call("get_self", json!({})).await {
            assert_eq!(me, identity);
            online = true;
            break;
        }
    }
    ensure!(online, "Bot did not recover from WSS server restart");
    let gap = api
        .call("get_events", json!({"cursor":unchanged["cursor"]}))
        .await?;
    ensure!(
        gap["gap"] == true,
        "expected cursor gap on reconnect: {gap}"
    );
    let (mut owner, _) = Peer::connect(&addr, "owner", &user, Some(&pin)).await?;
    let bot = me["bot"]["id"].as_str().unwrap();
    command(
        &mut owner,
        Command::History {
            channel: c,
            before: None,
        },
    )
    .await?;
    api.call("subscribe_events", json!({})).await?;
    command(
        &mut owner,
        Command::Mention {
            channel: c,
            text: "@CLI hello".into(),
            members: vec![bot.into()],
            reply_to: None,
        },
    )
    .await?;
    let events = api
        .call("wait_for_events", json!({"timeout_ms":2000}))
        .await?;
    api.call(
        "reply_message",
        json!({"channel_id":c,"message_id":events["events"][0]["message_id"],"text":"cli ok"}),
    )
    .await?;
    if let Ok(seconds) = std::env::var("PC_BOT_SOAK_SECONDS") {
        let start = std::time::Instant::now();
        let duration = seconds.parse::<u64>()?;
        let pid = restarted.0.id().to_string();
        let mut iteration = 0u64;
        while start.elapsed().as_secs() < duration {
            command(&mut owner, Request::Status)
                .await
                .context("test owner keepalive")?;
            if iteration % 6 == 1 {
                for i in 0..3 {
                    command(
                        &mut owner,
                        Command::Mention {
                            channel: c,
                            text: format!("@CLI burst {i}"),
                            members: vec![bot.into()],
                            reply_to: None,
                        },
                    )
                    .await?;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
                let events = api.call("get_events", json!({})).await?;
                ensure!(
                    events["gap"] == false
                        && events["events"].as_array().is_some_and(|a| a.len() == 3),
                    "missed burst"
                );
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
            if cfg!(target_os = "linux") {
                let ps = std::process::Command::new("ps")
                    .args(["-p", &pid, "-o", "etime=,rss=,pcpu=,time="])
                    .output()?;
                let status = cli().arg("--status").output()?;
                eprintln!(
                    "elapsed rss_kib cpu% cputime {} {}",
                    String::from_utf8_lossy(&ps.stdout).trim(),
                    String::from_utf8_lossy(&status.stdout).trim()
                );
            }
            assert!(restarted.0.try_wait()?.is_none());
            iteration += 1;
        }
    }
    ensure!(
        cli()
            .args(["--mcp-config", "--revoke", "my_agent"])
            .output()?
            .status
            .success()
    );
    assert!(api.call("get_self", json!({})).await.is_err());
    command(&mut owner, Request::Unlink).await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    ensure!(
        restarted.0.try_wait()?.is_some(),
        "unlinked process still running"
    );
    task.abort();
    srv.shutdown().await;
    eprintln!("CLI over WSS paired, persisted, replied and revoked");
    Ok(())
}
