use anyhow::Result;
use pigeon_client::{ConnectError, Identity, Link, LinkEvent, Peer, SessionOptions};
use pigeon_protocol::*;
use pigeon_server::{Server, Store};
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};
use tokio::task::JoinHandle;
use uuid::Uuid;
#[path = "flows/access.rs"]
mod access_tests;

async fn start(directory: &Path, bind: SocketAddr) -> Result<(Arc<Server>, JoinHandle<()>)> {
    let server = Arc::new(Server::open(directory, bind)?);
    let worker = server.clone();
    Ok((server, tokio::spawn(async move { worker.serve().await })))
}

#[tokio::test]
async fn maintenance_keeps_existing_sessions_then_blocks_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let bind = "127.0.0.1:0".parse()?;
    let (server, worker) = start(root, bind).await?;
    let address = server.local_addr()?.to_string();
    let user = Client::open(
        &address,
        "first",
        &Identity::generate()?,
        &server.fingerprint,
    )
    .await?;
    assert_eq!(user.peer.server_build, ServerBuild::local());
    let marker = root.join("maintenance.request");
    std::fs::write(&marker, [])?;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert!(!worker.is_finished());
    let next = Client::open(
        &address,
        "second",
        &Identity::generate()?,
        &server.fingerprint,
    )
    .await;
    assert!(next.err().unwrap().to_string().contains("维护"));
    user.peer.connection.close(0u8.into(), b"test disconnect");
    tokio::time::timeout(Duration::from_secs(6), worker).await??;
    server.shutdown().await;
    drop(server);
    assert!(Server::open(root, bind).is_err());
    std::fs::remove_file(marker)?;
    Server::open(root, bind)?.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn owner_capacity_is_live_persistent_and_does_not_evict() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let bind = "127.0.0.1:0".parse()?;
    let root = temp.path();
    std::fs::write(
        root.join("server.json"),
        r#"{"security":{"file_tcp":false,"retry":"always"}}"#,
    )?;
    let (server, task) = start(root, bind).await?;
    assert!(!server.file_tcp_enabled());
    assert!(Server::set_max_sessions(root, 5).is_err());
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let identity = Identity::generate()?;
    let guest_id = Identity::generate()?;
    let mut owner = Client::open(&addr, "owner", &identity, &pin).await?;
    assert_eq!(owner.state.max_sessions, 64);
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    let mut guest = Client::open(&addr, "guest", &guest_id, &pin).await?;
    let set = |max_sessions| Command::SetMaxSessions { max_sessions };
    assert!(
        guest
            .result(Uuid::new_v4(), set(10))
            .await?
            .unwrap()
            .contains("服主")
    );
    for invalid in [0, 2_147_483_648, u32::MAX] {
        assert!(owner.result(Uuid::new_v4(), set(invalid)).await?.is_some());
    }
    owner.command(set(1)).await?;
    guest
        .update(|s| s.max_sessions == 1 && s.members.len() == 2)
        .await?;
    let full = Client::open(&addr, "other", &Identity::generate()?, &pin).await;
    assert!(full.err().unwrap().to_string().contains("人数已满"));
    let mut replacement = Client::open(&addr, "guest", &guest_id, &pin).await?;
    replacement
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    owner.command(set(2_147_483_647)).await?;
    let mut room = new_room("large", ChannelLifetime::Permanent, None);
    if let Command::SaveChannel { capacity, .. } = &mut room {
        *capacity = MAX_SESSIONS;
    }
    owner.command(room).await?;
    let other = Client::open(&addr, "other", &Identity::generate()?, &pin).await?;
    assert_eq!(other.state.max_sessions, 2_147_483_647);
    assert!(
        other
            .state
            .channels
            .iter()
            .any(|view| view.channel.capacity == MAX_SESSIONS)
    );
    let mut roster = other.state.clone();
    let mut member = roster.members[0].clone();
    member.avatar = Avatar::from_rgb(&[0; (AVATAR_EDGE * AVATAR_EDGE * 3) as usize]);
    assert!(member.avatar.is_some());
    roster.members = vec![member; 300];
    let bytes = encode_snapshot(roster)?;
    assert_eq!(
        u32::from_be_bytes(bytes[..4].try_into()?) as usize,
        bytes.len() - 4
    );
    let ServerFrame::Snapshot { state } = serde_json::from_slice(&bytes[4..])? else {
        panic!("expected a snapshot");
    };
    assert_eq!(state.members.len(), 300);
    assert!(state.members.iter().all(|member| member.avatar.is_none()));
    drop((owner, guest, replacement, other));
    server.shutdown().await;
    task.await?;
    drop(server);
    let (server, task) = start(root, bind).await?;
    let owner = Client::open(&server.local_addr()?.to_string(), "owner", &identity, &pin).await?;
    assert_eq!(owner.state.max_sessions, 2_147_483_647);
    assert!(
        owner
            .state
            .channels
            .iter()
            .any(|view| view.channel.capacity == MAX_SESSIONS)
    );
    assert!(!server.file_tcp_enabled());
    server.shutdown().await;
    task.await?;
    drop(server);
    assert!(Server::set_max_sessions(root, 0).is_err());
    let maintenance = std::fs::OpenOptions::new()
        .write(true)
        .open(root.join("update.lock"))?;
    maintenance.try_lock()?;
    assert!(Server::set_max_sessions(root, 5).is_err());
    drop(maintenance);
    Server::set_max_sessions(root, DEFAULT_MAX_SESSIONS)?;
    let recovered = Server::open(root, bind)?;
    assert_eq!(recovered.startup_limits().0, DEFAULT_MAX_SESSIONS);
    recovered.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn disk_reserve_blocks_registration_but_keeps_existing_voice() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let bind = "127.0.0.1:0".parse()?;
    let id = Identity::generate()?;
    let (server, task) = start(root, bind).await?;
    let pin = server.fingerprint.clone();
    let first = Client::open(&server.local_addr()?.to_string(), "existing", &id, &pin).await?;
    drop(first);
    server.shutdown().await;
    task.await?;
    drop(server);
    std::fs::write(
        root.join("server.json"),
        r#"{"security":{"disk_reserve_mib":4294967295}}"#,
    )?;
    let (server, task) = start(root, bind).await?;
    let addr = server.local_addr()?.to_string();
    let error = Client::open(&addr, "new", &Identity::generate()?, &pin)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("磁盘空间不足"));
    let mut existing = Client::open(&addr, "existing", &id, &pin).await?;
    existing
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    existing
        .update(|state| state.room == Some(DEFAULT_VOICE))
        .await?;
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn community_actions_obey_channel_permissions_and_survive_restart() -> Result<()> {
    let test = tempfile::tempdir()?;
    let bind = "127.0.0.1:0".parse()?;
    let (server, task) = start(test.path(), bind).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let alice = Identity::generate()?;
    let bob = Identity::generate()?;
    let mut owner = Client::open(&addr, "Alice", &alice, &pin).await?;
    let mut guest = Client::open(&addr, "Bob", &bob, &pin).await?;
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    let profile = ServerProfile {
        name: "Night Squad".into(),
        icon: "🌙".into(),
        welcome: "欢迎".into(),
    };
    let update = Command::SetServerProfile {
        profile: profile.clone(),
    };
    assert!(guest.command(update.clone()).await.is_err());
    owner.command(update).await?;
    guest
        .update(|s| s.profile == profile && s.server == profile.name)
        .await?;
    let mut policy = owner.state.chat;
    policy.days = 30;
    assert!(
        owner
            .command(Command::ConfigureChat { policy })
            .await
            .is_err()
    );
    owner.command(enable_chat()).await?;
    owner.command(text_channel("private", Role::Admin)).await?;
    owner
        .update(|s| s.channels.iter().any(|c| c.channel.name == "private"))
        .await?;
    let hidden = owner
        .state
        .channels
        .iter()
        .find(|c| c.channel.name == "private")
        .unwrap()
        .channel
        .id;
    let say = |channel, text: &str| Command::Say {
        channel,
        text: text.into(),
        reply_to: None,
    };
    owner.command(open_text(hidden)).await?;
    owner
        .command(say(hidden, "@Bob private test-message"))
        .await?;
    owner.command(open_text(DEFAULT_TEXT)).await?;
    guest.command(open_text(DEFAULT_TEXT)).await?;
    guest.command(say(DEFAULT_TEXT, "original")).await?;
    let id = guest
        .frames
        .iter()
        .find_map(|f| match f {
            ServerFrame::Message { message } if message.text == "original" => Some(message.id),
            _ => None,
        })
        .unwrap();
    let change = |change| Command::ChangeMessage {
        channel: DEFAULT_TEXT,
        message_id: id,
        change,
    };
    assert!(
        owner
            .command(change(MessageChange::Edit("forged".into())))
            .await
            .is_err()
    );
    assert!(
        guest
            .command(change(MessageChange::Pin(true)))
            .await
            .is_err()
    );
    guest
        .command(change(MessageChange::Edit("@Alice test-message".into())))
        .await?;
    owner.command(change(MessageChange::Pin(true))).await?;
    owner
        .command(change(MessageChange::React("👍".into())))
        .await?;
    let search = |scope, query: &str| Command::SearchHistory {
        channel: DEFAULT_TEXT,
        query: query.into(),
        scope,
        before: None,
    };
    guest
        .command(search(SearchScope::Server, "test-message"))
        .await?;
    guest.command(search(SearchScope::Mentions, "")).await?;
    owner.command(search(SearchScope::Mentions, "")).await?;
    assert!(guest.frames.iter().any(|f|matches!(f,ServerFrame::SearchResults{scope:SearchScope::Server,messages,..} if messages.len()==1 && messages[0].id==id)));
    assert!(guest.frames.iter().any(|f|matches!(f,ServerFrame::SearchResults{scope:SearchScope::Mentions,messages,..} if messages.is_empty())));
    assert!(owner.frames.iter().any(|f|matches!(f,ServerFrame::SearchResults{scope:SearchScope::Mentions,messages,..} if messages.len()==1&&messages[0].id==id)));
    drop((owner, guest));
    server.shutdown().await;
    task.await?;
    drop(server);
    let (server, task) = start(test.path(), bind).await?;
    let mut guest = Client::open(&server.local_addr()?.to_string(), "Bob", &bob, &pin).await?;
    assert_eq!(guest.state.profile, profile);
    guest.command(open_text(DEFAULT_TEXT)).await?;
    guest.command(search(SearchScope::Pins, "")).await?;
    assert!(guest.frames.iter().any(|f|matches!(f,ServerFrame::SearchResults{scope:SearchScope::Pins,messages,..} if messages.len()==1 && messages[0].text=="@Alice test-message" && messages[0].state.edited && messages[0].state.reactions.len()==1)));
    guest
        .command(Command::RecallMessage {
            channel: DEFAULT_TEXT,
            message_id: id,
        })
        .await?;
    assert!(
        guest
            .command(change(MessageChange::React("👍".into())))
            .await
            .is_err()
    );
    guest.command(search(SearchScope::Pins, "")).await?;
    assert!(guest.frames.iter().any(|f|matches!(f,ServerFrame::SearchResults{scope:SearchScope::Pins,messages,..} if messages.is_empty())));
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn gateway_hides_transport_address_and_registered_users_can_return() -> Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::write(
        root.path().join("server.json"),
        r#"{"security":{"trusted_proxies":["127.0.0.1"],"new_guests_per_minute":1}}"#,
    )?;
    let (server, task) = start(root.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let id = Identity::generate()?;
    let mut first = Client::open(&addr, "first", &id, &server.fingerprint).await?;
    first
        .command(Command::GetMemberConnectionInfo {
            member: id.fingerprint(),
        })
        .await?;
    assert!(first.frames.iter().any(|frame| matches!(frame,
        ServerFrame::MemberConnectionInfo {info} if info.client_address.is_none())));
    let err = Client::open(&addr, "next", &Identity::generate()?, &server.fingerprint)
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("注册繁忙"));
    let _back = Client::open(&addr, "returning", &id, &server.fingerprint).await?;
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "explicit loopback capacity test above the former 80-permit ceiling"]
async fn capacity_above_80_live_sessions() -> Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::write(
        root.path().join("server.json"),
        r#"{"security":{"egress_kbps":1000000}}"#,
    )?;
    let (server, task) = start(root.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let mut owner =
        Client::open(&addr, "owner", &Identity::generate()?, &server.fingerprint).await?;
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    owner
        .command(Command::SetMaxSessions { max_sessions: 82 })
        .await?;
    let mut readers = tokio::task::JoinSet::new();
    for n in 1..82 {
        let mut client = Client::open(
            &addr,
            &format!("user{n}"),
            &Identity::generate()?,
            &server.fingerprint,
        )
        .await?;
        readers.spawn(async move { while client.peer.receive().await.is_ok() {} });
    }
    owner.update(|s| s.members.len() == 82).await?;
    assert!(readers.try_join_next().is_none());
    assert!(
        Client::open(&addr, "extra", &Identity::generate()?, &server.fingerprint)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("人数已满")
    );
    println!("82 simultaneous loopback identities verified");
    server.shutdown().await;
    task.await?;
    Ok(())
}

fn enable_chat() -> Command {
    Command::ConfigureChat {
        policy: ChatPolicy {
            voice: true,
            direct: true,
            mail: true,
            text: true,
            search: true,
            burst: 30,
            ..Default::default()
        },
    }
}
fn text_channel(name: &str, role: Role) -> Command {
    Command::SaveChannel {
        channel: None,
        password: None,
        parent: None,
        name: name.into(),
        topic: String::new(),
        capacity: 0,
        access: Access {
            join: Some(role),
            ..Default::default()
        },
        lifetime: None,
        description: None,
        category: None,
        text_only: Some(true),
        voice_kbps: None,
    }
}
fn open_text(channel: i64) -> Command {
    Command::History {
        channel,
        before: None,
    }
}
struct Client {
    peer: Peer,
    state: Snapshot,
    frames: Vec<ServerFrame>,
}

impl Client {
    async fn open(
        address: &str,
        nickname: &str,
        identity: &Identity,
        fingerprint: &str,
    ) -> Result<Self> {
        let (peer, state) = Peer::connect(address, nickname, identity, Some(fingerprint)).await?;
        Ok(Self {
            peer,
            state,
            frames: Vec::new(),
        })
    }

    async fn read(&mut self) -> Result<ServerFrame> {
        let frame = self.peer.receive().await?;
        if let ServerFrame::Snapshot { state } = &frame {
            self.state = state.clone();
        }
        self.frames.push(frame.clone());
        Ok(frame)
    }

    async fn command(&mut self, command: Command) -> Result<()> {
        if let Some(error) = self.result(Uuid::new_v4(), command).await? {
            anyhow::bail!("{error}");
        }
        Ok(())
    }

    async fn result(&mut self, request: Uuid, command: Command) -> Result<Option<String>> {
        self.peer.request(request, command).await?;
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if let ServerFrame::Result { id, error } = self.read().await?
                    && id == request
                {
                    return Ok(error);
                }
            }
        })
        .await?
    }

    async fn update(&mut self, predicate: impl Fn(&Snapshot) -> bool) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(4), async {
            while !predicate(&self.state) {
                self.read().await?;
            }
            Ok(())
        })
        .await?
    }

    async fn expect(&mut self, predicate: impl Fn(&ServerFrame) -> bool) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if predicate(&self.read().await?) {
                    return Ok(());
                }
            }
        })
        .await?
    }

    fn voice(&self, epoch: u64, sequence: u32) -> Result<()> {
        self.peer.connection.send_datagram(
            Voice {
                epoch,
                speaker: 0,
                sequence,
                opus: vec![0xf8, 0xff, 0xfe].into(),
            }
            .encode(),
        )?;
        Ok(())
    }

    async fn hear(&self) -> Result<Voice> {
        let frame =
            tokio::time::timeout(Duration::from_secs(2), self.peer.connection.read_datagram())
                .await??;
        Voice::decode(frame).ok_or_else(|| anyhow::anyhow!("invalid voice frame"))
    }

    async fn silent(&self) {
        assert!(
            tokio::time::timeout(
                Duration::from_millis(130),
                self.peer.connection.read_datagram()
            )
            .await
            .is_err()
        );
    }

    fn role(&self) -> Role {
        self.state
            .members
            .iter()
            .find(|member| member.id == self.state.me)
            .unwrap()
            .role
    }
}

#[tokio::test]
async fn pins_membership_text_voice_moderation_and_restore() -> Result<()> {
    let test = tempfile::tempdir()?;
    let live = test.path().join("live");
    let (server, task) = start(&live, "127.0.0.1:0".parse()?).await?;
    let address = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let alice = Identity::generate()?;
    let bob = Identity::generate()?;
    let eve = Identity::generate()?;
    match Peer::connect(&address, "Alice", &alice, None).await {
        Err(ConnectError::TrustRequired { fingerprint }) => assert_eq!(fingerprint, pin),
        Err(error) => return Err(error.into()),
        Ok(_) => anyhow::bail!("首次连接跳过了指纹确认"),
    }
    assert!(
        matches!(Peer::connect(&address, "Alice", &alice, Some(&"0".repeat(64))).await,
        Err(ConnectError::PinMismatch { received, .. }) if received == pin)
    );

    let mut a = Client::open(&address, "Alice", &alice, &pin).await?;
    let mut b = Client::open(&address, "Bob", &bob, &pin).await?;
    let mut c = Client::open(&address, "Eve", &eve, &pin).await?;
    a.update(|state| state.members.len() == 3).await?;
    let token = server.owner_token.clone().expect("new server token");
    assert!(
        c.result(
            Uuid::new_v4(),
            Command::ClaimOwner {
                token: "x".repeat(48)
            }
        )
        .await?
        .is_some()
    );
    a.command(Command::ClaimOwner {
        token: token.clone(),
    })
    .await?;
    assert_eq!(a.role(), Role::Owner);
    assert!(
        b.result(Uuid::new_v4(), Command::ClaimOwner { token })
            .await?
            .is_some()
    );
    a.command(Command::SetRole {
        member: b.state.me.clone(),
        role: Role::Member,
    })
    .await?;
    b.update(|state| {
        state
            .members
            .iter()
            .any(|member| member.id == state.me && member.role == Role::Member)
    })
    .await?;

    a.command(Command::SaveChannel {
        password: None,
        channel: None,
        parent: Some(2),
        name: "小队".into(),
        topic: "频道隔离".into(),
        capacity: 2,
        lifetime: None,
        description: None,
        category: None,
        text_only: None,
        voice_kbps: None,
        access: Access {
            view: Some(Role::Member),
            ..Default::default()
        },
    })
    .await?;
    let room = a
        .state
        .channels
        .iter()
        .find(|view| view.channel.name == "小队")
        .unwrap()
        .channel
        .id;
    let old_epoch = a.state.epoch;
    assert!(
        c.result(Uuid::new_v4(), Command::Join { channel: room })
            .await?
            .is_some()
    );
    assert!(c.state.channels.iter().all(|view| view.channel.id != room));
    assert!(
        c.result(
            Uuid::new_v4(),
            Command::History {
                channel: room,
                before: None
            }
        )
        .await?
        .is_some()
    );
    a.command(Command::Join { channel: room }).await?;
    b.command(Command::Join { channel: room }).await?;

    a.command(enable_chat()).await?;
    let text_id = Uuid::new_v4();
    let say = Command::Say {
        channel: room,
        text: "PigeonChat 联调消息".into(),
        reply_to: None,
    };
    assert!(a.result(text_id, say.clone()).await?.is_none());
    assert!(a.result(text_id, say).await?.is_none());
    assert!(b.result(Uuid::new_v4(), open_text(room)).await?.is_some());
    assert_eq!(b.frames.iter().filter(|frame| matches!(frame, ServerFrame::Message { message } if message.client_id == text_id)).count(), 1);
    assert!(!b.frames.iter().any(
        |frame| matches!(frame, ServerFrame::History { messages, .. }
        if messages.len() == 1 && messages[0].client_id == text_id)
    ));
    assert!(
        c.result(Uuid::new_v4(), open_text(DEFAULT_VOICE))
            .await?
            .is_some()
    );
    assert!(!c.frames.iter().any(
        |frame| matches!(frame, ServerFrame::Message { message } if message.client_id == text_id)
    ));
    assert!(
        c.state
            .members
            .iter()
            .all(|member| member.room != Some(room))
    );

    a.voice(old_epoch, 1)?;
    b.silent().await;
    a.voice(a.state.epoch, 2)?;
    let voice = b.hear().await?;
    assert_eq!(voice.epoch, b.state.epoch);
    assert_eq!(voice.sequence, 2);
    c.silent().await;
    b.voice(b.state.epoch, 3)?;
    assert_eq!(a.hear().await?.sequence, 3);

    let b_id = b.state.me.clone();
    let a_id = a.state.me.clone();
    let dm = Uuid::new_v4();
    assert!(
        a.result(
            dm,
            Command::Whisper {
                member: b_id.clone(),
                text: "私聊正文".into()
            }
        )
        .await?
        .is_none()
    );
    b.command(Command::ConfirmDirect {
        sender: a_id.clone(),
        message: dm,
    })
    .await?;
    assert!(
        b.frames
            .iter()
            .any(|frame| matches!(frame, ServerFrame::Direct { message } if message.id == dm))
    );
    assert!(a.result(Uuid::new_v4(), open_text(room)).await?.is_some());
    assert!(
        a.frames
            .iter()
            .any(|frame| matches!(frame, ServerFrame::DirectDelivered { id } if *id == dm))
    );
    assert!(
        c.result(Uuid::new_v4(), open_text(DEFAULT_VOICE))
            .await?
            .is_some()
    );
    assert!(
        !c.frames
            .iter()
            .any(|frame| matches!(frame, ServerFrame::Direct { .. }))
    );

    a.command(Command::Mute {
        member: b_id.clone(),
        muted: true,
    })
    .await?;
    b.update(|state| {
        state
            .members
            .iter()
            .any(|member| member.id == b_id && member.server_muted)
    })
    .await?;
    b.voice(b.state.epoch, 4)?;
    a.silent().await;
    let prior = b.state.epoch;
    a.command(Command::Move {
        member: b_id.clone(),
        channel: DEFAULT_VOICE,
    })
    .await?;
    b.update(|state| state.room == Some(DEFAULT_VOICE)).await?;
    assert_ne!(prior, b.state.epoch);
    a.voice(a.state.epoch, 5)?;
    b.silent().await;

    let c_id = c.state.me.clone();
    a.command(Command::Ban {
        member: c_id.clone(),
        reason: "测试".into(),
    })
    .await?;
    assert!(
        matches!(Peer::connect(&address, "Eve", &eve, Some(&pin)).await,
        Err(ConnectError::Rejected(reason)) if reason.contains("封禁"))
    );
    a.command(Command::ListBans).await?;
    assert!(a.frames.iter().any(
        |frame| matches!(frame, ServerFrame::Bans { bans } if bans.iter().any(|ban| ban.id == c_id))
    ));
    a.command(Command::Unban { member: c_id }).await?;
    let _ = Client::open(&address, "Eve", &eve, &pin).await?;

    let restored = test.path().join("restored");
    std::fs::create_dir(&restored)?;
    Store::backup(
        &live.join("community.sqlite3"),
        &restored.join("community.sqlite3"),
    )?;
    std::fs::copy(live.join("tls.json"), restored.join("tls.json"))?;
    std::fs::copy(live.join("server.json"), restored.join("server.json"))?;
    drop((a, b, c));
    server.shutdown().await;
    task.await?;
    let (copy, copy_task) = start(&restored, "127.0.0.1:0".parse()?).await?;
    assert_eq!(copy.fingerprint, pin);
    assert!(copy.owner_token.is_none());
    let mut recovered =
        Client::open(&copy.local_addr()?.to_string(), "Alice", &alice, &pin).await?;
    assert_eq!(recovered.role(), Role::Owner);
    assert!(
        recovered
            .state
            .channels
            .iter()
            .any(|channel| channel.channel.id == room)
    );
    recovered.command(Command::Join { channel: room }).await?;
    assert!(
        recovered
            .result(Uuid::new_v4(), open_text(room))
            .await?
            .is_some()
    );
    assert!(!recovered.frames.iter().any(
        |frame| matches!(frame, ServerFrame::History { messages, .. }
        if messages.len() == 1 && messages[0].client_id == text_id)
    ));
    copy.shutdown().await;
    copy_task.await?;
    Ok(())
}

#[tokio::test]
async fn reconnect_restores_room_and_stable_identity() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (first, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let address = first.local_addr()?;
    let id = Identity::generate()?;
    let pin = first.fingerprint.clone();
    let mut link = Link::start(
        &tokio::runtime::Handle::current(),
        address.to_string(),
        "重连测试".into(),
        id.clone(),
        Some(pin),
        true,
        Default::default(),
    );
    let first_state = next_online(&mut link).await?;
    assert_eq!(first_state.me, id.fingerprint());
    assert_eq!(first_state.room, None);
    assert!(link.request(
        Uuid::new_v4(),
        Command::Join {
            channel: DEFAULT_VOICE
        }
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = link.events.recv().await {
            if matches!(event, LinkEvent::Control(ServerFrame::Snapshot { state }) if state.room == Some(DEFAULT_VOICE)) { return; }
        }
        panic!("client exited");
    }).await?;
    assert!(link.request(
        Uuid::new_v4(),
        Command::Rename {
            name: "重连后的昵称".into()
        }
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = link.events.recv().await {
            if matches!(event, LinkEvent::Control(ServerFrame::Snapshot { state })
                if state.members.iter().any(|member| member.id == state.me && member.name == "重连后的昵称"))
            { return; }
        }
        panic!("client exited");
    }).await?;
    first.shutdown().await;
    task.await?;
    drop(first);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let (second, task) = loop {
        match start(test.path(), address).await {
            Ok(server) => break server,
            Err(error)
                if tokio::time::Instant::now() < deadline
                    && error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|cause| cause.kind() == std::io::ErrorKind::AddrInUse) =>
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(error) => return Err(error),
        }
    };
    let state = next_online(&mut link).await?;
    assert_eq!(state.me, first_state.me);
    assert_eq!(state.room, Some(DEFAULT_VOICE));
    assert!(
        state
            .members
            .iter()
            .any(|member| member.id == state.me && member.name == "重连后的昵称")
    );
    link.set_auto_reconnect(false);
    second.shutdown().await;
    task.await?;
    tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(event) = link.events.recv().await {
            match event {
                LinkEvent::Closed(_) => return Ok(()),
                LinkEvent::Reconnecting(_) => anyhow::bail!("reconnect was disabled"),
                _ => {}
            }
        }
        anyhow::bail!("missing closed event")
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn member_profiles_and_temporary_voice_permissions() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let mut owner = Client::open(&addr, "Owner", &Identity::generate()?, &pin).await?;
    let identity = Identity::generate()?;
    let mut guest = Client::open(&addr, "Guest", &identity, &pin).await?;
    let guest_id = guest.state.me.clone();
    assert!(guest.state.member_tools);
    assert!(matches!(
        serde_json::from_str::<ClientFrame>(r#"{"type":"hello","version":1}"#)?,
        ClientFrame::Hello {
            member_tools: false,
            activity: false,
            ..
        }
    ));

    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    owner
        .command(Command::SaveChannel {
            password: None,
            channel: Some(2),
            parent: None,
            name: "受控频道".into(),
            topic: "需要申请发言".into(),
            capacity: 0,
            lifetime: None,
            description: None,
            category: None,
            text_only: None,
            voice_kbps: None,
            access: Access {
                speak: Some(Role::Member),
                ..Default::default()
            },
        })
        .await?;
    owner.command(Command::Join { channel: 2 }).await?;
    guest.command(Command::Join { channel: 2 }).await?;

    assert!(
        guest
            .result(
                Uuid::new_v4(),
                Command::Rename {
                    name: "A\nB".into()
                }
            )
            .await?
            .is_some()
    );
    guest
        .command(Command::Rename {
            name: "新昵称".into(),
        })
        .await?;
    guest
        .command(Command::SetDescription {
            description: "这是公开简介".into(),
        })
        .await?;
    let avatar = Avatar::from_rgb(&vec![128; (AVATAR_EDGE * AVATAR_EDGE * 3) as usize]).unwrap();
    guest
        .command(Command::SetAvatar {
            avatar: Some(avatar.clone()),
        })
        .await?;
    let invalid: Avatar = serde_json::from_str(r#""bad""#)?;
    assert!(
        guest
            .result(
                Uuid::new_v4(),
                Command::SetAvatar {
                    avatar: Some(invalid)
                }
            )
            .await?
            .is_some()
    );
    owner
        .update(|state| {
            state.members.iter().any(|member| {
                member.id == guest_id
                    && member.name == "新昵称"
                    && member.description == "这是公开简介"
                    && member.avatar.as_ref() == Some(&avatar)
            })
        })
        .await?;

    let blocked = guest.state.epoch;
    guest.voice(blocked, 10)?;
    owner.silent().await;
    assert!(
        guest
            .result(Uuid::new_v4(), Command::RequestVoice { channel: 1 })
            .await?
            .is_some()
    );
    guest.command(Command::RequestVoice { channel: 2 }).await?;
    assert!(
        guest
            .result(Uuid::new_v4(), Command::RequestVoice { channel: 2 })
            .await?
            .is_some()
    );
    assert!(owner.result(Uuid::new_v4(), open_text(2)).await?.is_some());
    assert!(owner.frames.iter().any(|frame| matches!(frame, ServerFrame::VoiceRequested { member, channel: 2 } if member == &guest_id)));

    assert!(
        guest
            .result(
                Uuid::new_v4(),
                Command::GrantVoice {
                    member: guest_id.clone(),
                    channel: 2,
                    granted: true
                }
            )
            .await?
            .is_some()
    );
    assert!(
        owner
            .result(
                Uuid::new_v4(),
                Command::GrantVoice {
                    member: guest_id.clone(),
                    channel: 1,
                    granted: true
                }
            )
            .await?
            .is_some()
    );
    owner
        .command(Command::GrantVoice {
            member: guest_id.clone(),
            channel: 2,
            granted: true,
        })
        .await?;
    guest
        .update(|state| {
            state
                .channels
                .iter()
                .any(|view| view.channel.id == 2 && view.can_speak)
        })
        .await?;
    assert_ne!(guest.state.epoch, blocked);
    guest.voice(blocked, 11)?;
    owner.silent().await;
    let granted_epoch = guest.state.epoch;
    owner
        .command(new_room("旁支", ChannelLifetime::Permanent, None))
        .await?;
    guest
        .update(|s| s.channels.iter().any(|v| v.channel.name == "旁支"))
        .await?;
    assert_eq!(guest.state.epoch, granted_epoch);
    assert!(
        guest
            .state
            .members
            .iter()
            .any(|m| m.id == guest_id && m.voice_granted)
    );
    guest.voice(guest.state.epoch, 12)?;
    assert_eq!(owner.hear().await?.sequence, 12);

    owner
        .command(Command::GrantVoice {
            member: guest_id.clone(),
            channel: 2,
            granted: false,
        })
        .await?;
    guest
        .update(|state| {
            state
                .channels
                .iter()
                .any(|view| view.channel.id == 2 && !view.can_speak)
        })
        .await?;
    guest.voice(guest.state.epoch, 13)?;
    owner.silent().await;
    owner
        .command(Command::GrantVoice {
            member: guest_id.clone(),
            channel: 2,
            granted: true,
        })
        .await?;
    guest.command(Command::LeaveVoice).await?;
    guest.command(Command::Join { channel: 2 }).await?;
    assert!(
        guest
            .state
            .members
            .iter()
            .any(|member| member.id == guest_id && !member.voice_granted)
    );

    drop(guest);
    let mut restored = Client::open(&addr, "新昵称", &identity, &pin).await?;
    assert!(
        restored
            .state
            .members
            .iter()
            .any(|member| member.id == guest_id
                && member.description == "这是公开简介"
                && member.avatar.as_ref() == Some(&avatar))
    );
    restored
        .command(Command::SetAvatar { avatar: None })
        .await?;
    assert!(
        restored
            .state
            .members
            .iter()
            .any(|member| member.id == guest_id
                && member.description == "这是公开简介"
                && member.avatar.is_none())
    );
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn presence_away_and_pokes_follow_room_visibility() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let address = server.local_addr()?.to_string();
    let pin = &server.fingerprint;
    let mut owner = Client::open(&address, "Owner", &Identity::generate()?, pin).await?;
    let mut guest = Client::open(&address, "Guest", &Identity::generate()?, pin).await?;
    let mut observer = Client::open(&address, "Observer", &Identity::generate()?, pin).await?;
    let guest_id = guest.state.me.clone();
    let owner_id = owner.state.me.clone();
    assert!(owner.state.activity && guest.state.activity);
    owner
        .expect(|frame| {
            matches!(
                frame,
                ServerFrame::Presence {
                    event: Presence::ServerJoined,
                    in_channel: false,
                    member: Some(name),
                } if name == "Guest"
            )
        })
        .await?;
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    owner
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    guest
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    owner
        .expect(|frame| {
            matches!(
                frame,
                ServerFrame::Presence {
                    event: Presence::ChannelJoined,
                    in_channel: true,
                    ..
                }
            )
        })
        .await?;
    guest.command(Command::LeaveVoice).await?;
    owner
        .expect(|frame| {
            matches!(
                frame,
                ServerFrame::Presence {
                    event: Presence::ChannelLeft,
                    in_channel: true,
                    ..
                }
            )
        })
        .await?;
    guest
        .command(Command::SetAway {
            message: Some("  稍后回来  ".into()),
        })
        .await?;
    owner
        .update(|state| {
            state
                .members
                .iter()
                .any(|member| member.id == guest_id && member.away.as_deref() == Some("稍后回来"))
        })
        .await?;
    guest.command(Command::SetAway { message: None }).await?;
    owner
        .update(|state| {
            state
                .members
                .iter()
                .any(|member| member.id == guest_id && member.away.is_none())
        })
        .await?;

    owner
        .command(Command::Poke {
            member: guest_id.clone(),
            text: "开局了".into(),
        })
        .await?;
    guest.expect(|frame| matches!(frame, ServerFrame::Poked { name, text } if name == "Owner" && text == "开局了")).await?;
    assert!(
        owner
            .result(
                Uuid::new_v4(),
                Command::Poke {
                    member: guest_id,
                    text: String::new()
                }
            )
            .await?
            .is_some()
    );
    observer
        .command(Command::SetAudio {
            mic_muted: true,
            deafened: false,
        })
        .await?;
    assert!(
        !observer
            .frames
            .iter()
            .any(|frame| matches!(frame, ServerFrame::Poked { .. }))
    );

    owner
        .command(Command::SaveChannel {
            password: None,
            channel: Some(2),
            parent: None,
            name: "管理员房间".into(),
            topic: String::new(),
            capacity: 0,
            access: Access {
                view: Some(Role::Admin),
                ..Access::default()
            },
            lifetime: None,
            description: None,
            category: None,
            text_only: None,
            voice_kbps: None,
        })
        .await?;
    owner.command(Command::Join { channel: 2 }).await?;
    guest
        .update(|state| !state.members.iter().any(|member| member.id == owner_id))
        .await?;
    assert!(
        guest
            .result(
                Uuid::new_v4(),
                Command::Poke {
                    member: owner_id,
                    text: String::new()
                }
            )
            .await?
            .is_some()
    );
    guest.frames.clear();
    owner.peer.connection.close(0u8.into(), b"test disconnect");
    guest
        .expect(|frame| matches!(frame, ServerFrame::Snapshot { .. }))
        .await?;
    assert!(!guest.frames.iter().any(|frame| matches!(
        frame,
        ServerFrame::Presence {
            event: Presence::ServerLeft,
            ..
        }
    )));

    observer
        .peer
        .connection
        .close(0u8.into(), b"test disconnect");
    guest
        .expect(|frame| {
            matches!(
                frame,
                ServerFrame::Presence {
                    event: Presence::ServerLeft,
                    in_channel: false,
                    member: Some(name),
                } if name == "Observer"
            )
        })
        .await?;
    server.shutdown().await;
    task.await?;
    Ok(())
}

fn new_room(name: &str, lifetime: ChannelLifetime, parent: Option<ChannelId>) -> Command {
    Command::SaveChannel {
        password: None,
        channel: None,
        parent,
        name: name.into(),
        topic: String::new(),
        capacity: 0,
        access: Access::default(),
        lifetime: Some(lifetime),
        description: Some("第一行\n第二行".into()),
        category: None,
        text_only: None,
        voice_kbps: None,
    }
}

#[tokio::test]
async fn voice_bitrate_is_admin_controlled_live_and_persistent() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let address = server.local_addr()?.to_string();
    let pin = &server.fingerprint;
    let mut owner = Client::open(&address, "Owner", &Identity::generate()?, pin).await?;
    let mut guest = Client::open(&address, "Guest", &Identity::generate()?, pin).await?;
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    guest
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    guest.update(|s| s.room == Some(DEFAULT_VOICE)).await?;
    let epoch = guest.state.epoch;
    let rate = |s: &Snapshot| {
        s.channels
            .iter()
            .find(|v| v.channel.id == DEFAULT_VOICE)
            .unwrap()
            .channel
            .voice_kbps
    };
    assert_eq!(rate(&guest.state), Some(DEFAULT_VOICE_KBPS));
    assert!(
        guest
            .state
            .channels
            .iter()
            .all(|v| !v.channel.text_only || v.channel.voice_kbps.is_none())
    );
    let edit = |value| {
        let mut request = new_room("Voice", ChannelLifetime::Permanent, None);
        if let Command::SaveChannel {
            channel,
            voice_kbps,
            ..
        } = &mut request
        {
            *channel = Some(DEFAULT_VOICE);
            *voice_kbps = value;
        }
        request
    };
    assert!(
        guest
            .result(Uuid::new_v4(), edit(Some(40)))
            .await?
            .is_some()
    );
    for invalid in [7, 29, 129] {
        assert!(
            owner
                .result(Uuid::new_v4(), edit(Some(invalid)))
                .await?
                .is_some()
        );
    }
    for text in [true, false] {
        let mut request = text_channel("Nonvoice", Role::Guest);
        if let Command::SaveChannel {
            category,
            text_only,
            voice_kbps,
            ..
        } = &mut request
        {
            *text_only = Some(text);
            *category = Some(!text);
            *voice_kbps = Some(40);
        }
        assert_eq!(
            owner.result(Uuid::new_v4(), request).await?.as_deref(),
            Some("仅语音频道可设置语音码率")
        );
    }
    for &value in VOICE_KBPS {
        owner.command(edit(Some(value))).await?;
        guest.update(|s| rate(s) == Some(value)).await?;
        assert_eq!(
            (guest.state.epoch, guest.state.room),
            (epoch, Some(DEFAULT_VOICE))
        );
    }
    // Older editors omit the field. Their updates must not reset the channel.
    owner.command(edit(None)).await?;
    server.shutdown().await;
    task.await?;
    drop(server);
    let rooms = Store::open(&test.path().join("community.sqlite3"), 7)?.channels()?;
    assert_eq!(
        rooms
            .iter()
            .find(|r| r.id == DEFAULT_VOICE)
            .unwrap()
            .voice_kbps,
        Some(128)
    );
    Ok(())
}

#[tokio::test]
async fn temporary_branches_expire_and_semi_permanent_rooms_stop_at_restart() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let address = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let identity = Identity::generate()?;
    let mut owner = Client::open(&address, "Owner", &identity, &pin).await?;
    let mut guest = Client::open(&address, "Guest", &Identity::generate()?, &pin).await?;
    assert!(
        guest
            .result(
                Uuid::new_v4(),
                new_room("访客", ChannelLifetime::Temporary, None)
            )
            .await?
            .is_some()
    );
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;

    owner
        .command(new_room("临时分支", ChannelLifetime::Temporary, None))
        .await?;
    let branch = owner.state.room.expect("creator joins temporary branch");
    assert_ne!(branch, DEFAULT_VOICE);
    assert!(
        owner
            .result(
                Uuid::new_v4(),
                new_room("不能长期保留", ChannelLifetime::Permanent, Some(branch))
            )
            .await?
            .is_some()
    );
    owner
        .command(new_room(
            "临时子频道",
            ChannelLifetime::Temporary,
            Some(branch),
        ))
        .await?;
    let child = owner.state.room.expect("creator joins temporary child");
    assert_ne!(child, branch);
    assert!(
        owner
            .state
            .channels
            .iter()
            .any(|room| room.channel.id == branch)
    );
    guest.command(Command::Join { channel: child }).await?;
    owner.command(enable_chat()).await?;
    owner
        .command(Command::Say {
            channel: child,
            text: "临时频道消息".into(),
            reply_to: None,
        })
        .await?;
    owner
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    assert!(
        owner
            .state
            .channels
            .iter()
            .any(|room| room.channel.id == child)
    );
    guest
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    assert!(
        !guest
            .state
            .channels
            .iter()
            .any(|room| [branch, child].contains(&room.channel.id))
    );

    owner
        .command(new_room("半永久分支", ChannelLifetime::SemiPermanent, None))
        .await?;
    let semi = owner
        .state
        .channels
        .iter()
        .find(|room| room.channel.name == "半永久分支")
        .unwrap()
        .channel
        .id;
    owner
        .command(new_room(
            "半永久子频道",
            ChannelLifetime::SemiPermanent,
            Some(semi),
        ))
        .await?;
    assert_eq!(owner.state.room, Some(DEFAULT_VOICE));
    owner
        .command(new_room("保留详情", ChannelLifetime::Permanent, None))
        .await?;
    let permanent = owner
        .state
        .channels
        .iter()
        .find(|room| room.channel.name == "保留详情")
        .unwrap()
        .channel
        .id;
    owner
        .command(Command::SaveChannel {
            password: None,
            channel: Some(permanent),
            parent: None,
            name: "旧客户端改名".into(),
            topic: String::new(),
            capacity: 0,
            access: Access::default(),
            lifetime: None,
            description: None,
            category: None,
            text_only: None,
            voice_kbps: None,
        })
        .await?;
    owner.command(Command::Join { channel: semi }).await?;
    owner
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    assert!(
        owner
            .state
            .channels
            .iter()
            .any(|room| room.channel.id == semi)
    );
    drop((owner, guest));
    server.shutdown().await;
    task.await?;
    drop(server);

    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let owner = Client::open(&server.local_addr()?.to_string(), "Owner", &identity, &pin).await?;
    assert!(
        owner
            .state
            .channels
            .iter()
            .all(|room| room.channel.lifetime == ChannelLifetime::Permanent)
    );
    let details = owner
        .state
        .channels
        .iter()
        .find(|room| room.channel.id == permanent)
        .unwrap();
    assert_eq!(details.channel.name, "旧客户端改名");
    assert_eq!(details.channel.description, "第一行\n第二行");
    assert!(
        Store::open(&test.path().join("community.sqlite3"), 7)?
            .history(child, None)?
            .0
            .is_empty()
    );
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn channels_are_grouped_sorted_deleted_and_selected_on_admission() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let owner_identity = Identity::generate()?;
    let mut owner = Client::open(&addr, "Owner", &owner_identity, &pin).await?;
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    owner
        .command(Command::SaveChannel {
            password: None,
            channel: None,
            parent: None,
            name: "小队分组".into(),
            topic: String::new(),
            capacity: 0,
            access: Access::default(),
            lifetime: None,
            description: None,
            category: Some(true),
            text_only: None,
            voice_kbps: None,
        })
        .await?;
    let group = owner
        .state
        .channels
        .iter()
        .find(|item| item.channel.category)
        .unwrap();
    assert!(!group.can_join && !group.can_speak && !group.can_chat);
    let group = group.channel.id;
    for name in ["频道 A", "频道 B", "频道 C"] {
        owner
            .command(new_room(name, ChannelLifetime::Permanent, Some(group)))
            .await?;
    }
    let children = |state: &Snapshot| {
        state
            .channels
            .iter()
            .filter(|view| view.channel.parent == Some(group))
            .map(|view| view.channel.id)
            .collect::<Vec<_>>()
    };
    let [a, b, c]: [ChannelId; 3] = children(&owner.state).try_into().unwrap();
    owner
        .command(Command::OrderChannel {
            channel: c,
            direction: ChannelOrder::First,
        })
        .await?;
    owner
        .command(Command::OrderChannel {
            channel: b,
            direction: ChannelOrder::Up,
        })
        .await?;
    assert_eq!(children(&owner.state), [c, b, a]);
    owner
        .command(Command::OrderChannel {
            channel: group,
            direction: ChannelOrder::First,
        })
        .await?;
    assert_eq!(
        owner
            .state
            .channels
            .iter()
            .find(|view| view.channel.parent.is_none())
            .unwrap()
            .channel
            .id,
        group
    );

    drop(owner);
    server.shutdown().await;
    task.await?;
    drop(server);
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let mut owner = Client::open(&addr, "Owner", &owner_identity, &pin).await?;
    assert_eq!(children(&owner.state), [c, b, a]);
    let guest_identity = Identity::generate()?;
    let mut guest = Link::start(
        &tokio::runtime::Handle::current(),
        addr.clone(),
        "Guest".into(),
        guest_identity,
        Some(pin.clone()),
        false,
        SessionOptions {
            initial_channel: Some(a),
            invite: None,
            password: None,
        },
    );
    assert_eq!(next_online(&mut guest).await?.room, Some(a));
    assert!(
        owner
            .result(
                Uuid::new_v4(),
                Command::DeleteChannel {
                    channel: group,
                    recursive: false
                }
            )
            .await?
            .is_some()
    );
    owner
        .command(Command::DeleteChannel {
            channel: group,
            recursive: true,
        })
        .await?;
    assert!(
        !owner
            .state
            .channels
            .iter()
            .any(|view| [group, a, b, c].contains(&view.channel.id))
    );
    tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(event) = guest.events.recv().await {
            if let LinkEvent::Control(ServerFrame::Snapshot { state }) = event
                && state.room.is_none()
            {
                return Ok::<_, anyhow::Error>(());
            }
        }
        anyhow::bail!("client event stream closed while checking fallback")
    })
    .await??;
    let mut fallback = Link::start(
        &tokio::runtime::Handle::current(),
        addr,
        "Fallback".into(),
        Identity::generate()?,
        Some(pin),
        false,
        SessionOptions {
            initial_channel: Some(a),
            invite: None,
            password: None,
        },
    );
    assert_eq!(next_online(&mut fallback).await?.room, None);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(4), fallback.events.recv()).await?,
        Some(LinkEvent::ChannelUnavailable)
    ));
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn server_password_requires_owner_persists_and_can_be_recovered_locally() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let owner_id = Identity::generate()?;
    let guest_id = Identity::generate()?;
    let mut owner = Client::open(&addr, "Owner", &owner_id, &pin).await?;
    let mut guest = Client::open(&addr, "Guest", &guest_id, &pin).await?;
    let password = "测试密码 for loopback";
    let change = Command::SetServerPassword {
        password: Some(password.into()),
    };
    assert!(
        guest
            .result(Uuid::new_v4(), change.clone())
            .await?
            .is_some()
    );
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    owner.command(change).await?;
    assert!(owner.state.password_required);
    assert!(Server::clear_password(test.path()).is_err());
    assert!(
        matches!(Peer::connect(&addr, "Guest", &guest_id, Some(&pin)).await,
        Err(ConnectError::Rejected(ref reason)) if reason.contains("需要密码"))
    );
    assert!(
        matches!(Peer::connect_with_session(&addr, "Guest", &guest_id, Some(&pin), Some("wrong"), None).await,
        Err(ConnectError::Rejected(ref reason)) if reason.contains("不正确"))
    );
    let (_, connected) = Peer::connect_with_session(
        &addr,
        "Guest",
        &guest_id,
        Some(&pin),
        Some(password),
        Some(2),
    )
    .await?;
    assert_eq!(connected.room, Some(2));
    drop((guest, owner));
    server.shutdown().await;
    task.await?;
    drop(server);
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let (_, state) =
        Peer::connect_with_session(&addr, "Owner", &owner_id, Some(&pin), Some(password), None)
            .await?;
    assert!(state.password_required);
    server.shutdown().await;
    task.await?;
    drop(server);
    Server::clear_password(test.path())?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let guest = Client::open(&server.local_addr()?.to_string(), "Guest", &guest_id, &pin).await?;
    assert!(!guest.state.password_required);
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn voice_continues_without_polling_ui_events() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let address = server.local_addr()?.to_string();
    let mut a = Client::open(
        &address,
        "talker",
        &Identity::generate()?,
        &server.fingerprint,
    )
    .await?;
    a.command(Command::Join {
        channel: DEFAULT_VOICE,
    })
    .await?;
    let mut link = Link::start(
        &tokio::runtime::Handle::current(),
        address,
        "listener".into(),
        Identity::generate()?,
        Some(server.fingerprint.clone()),
        false,
        SessionOptions {
            initial_channel: Some(DEFAULT_VOICE),
            ..Default::default()
        },
    );
    let state = next_online(&mut link).await?;
    assert_eq!(state.room, Some(DEFAULT_VOICE));
    let mut audio = link.take_incoming_audio().unwrap();
    assert!(link.take_incoming_audio().is_none());
    // Leave the GUI event receiver untouched, including all history results.
    assert!(link.request(Uuid::new_v4(), open_text(DEFAULT_TEXT)));
    for sequence in 0..5 {
        a.voice(a.state.epoch, sequence)?;
        let mut packet = tokio::time::timeout(Duration::from_secs(2), audio.recv())
            .await?
            .unwrap();
        assert_eq!((packet.epoch, packet.sequence), (state.epoch, sequence));
        packet.speaker = 0;
        link.outgoing_audio.send(packet).await?;
        assert_eq!(a.hear().await?.sequence, sequence);
    }
    assert!(!link.events.is_empty());
    server.shutdown().await;
    task.await?;
    Ok(())
}

async fn next_online(link: &mut Link) -> Result<Snapshot> {
    tokio::time::timeout(Duration::from_secs(12), async {
        while let Some(event) = link.events.recv().await {
            match event {
                LinkEvent::Online(state, _) => return Ok(state),
                LinkEvent::Closed(reason) => anyhow::bail!("{reason}"),
                _ => {}
            }
        }
        anyhow::bail!("client event stream closed")
    })
    .await?
}

#[tokio::test]
async fn locked_channel_announcement_search_and_reorder_survive_restart() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let alice = Identity::generate()?;
    let bob = Identity::generate()?;
    let mut a = Client::open(&addr, "Alice", &alice, &pin).await?;
    let mut b = Client::open(&addr, "Bob", &bob, &pin).await?;
    a.command(Command::ClaimOwner {
        token: server.owner_token.clone().unwrap(),
    })
    .await?;
    let save = |channel, password: Option<&str>| Command::SaveChannel {
        channel,
        parent: None,
        name: "战术".into(),
        topic: "".into(),
        capacity: 1,
        lifetime: None,
        category: None,
        text_only: None,
        voice_kbps: None,
        description: None,
        access: Access::default(),
        password: password.map(str::to_owned),
    };
    let secret = "room-secret";
    let announcement = Command::SetAnnouncement {
        text: "今晚八点集合".into(),
    };
    assert!(
        b.result(Uuid::new_v4(), announcement.clone())
            .await?
            .is_some()
    );
    assert!(
        b.result(Uuid::new_v4(), save(None, Some(secret)))
            .await?
            .is_some()
    );
    a.command(announcement).await?;
    a.command(save(None, Some(secret))).await?;
    let room = a.state.tools.as_ref().unwrap().locked[0];
    assert!(!serde_json::to_string(&a.state)?.contains(secret));
    a.command(save(Some(room), None)).await?;
    a.command(Command::OrderChannel {
        channel: room,
        direction: ChannelOrder::At(DEFAULT_TEXT),
    })
    .await?;
    assert_eq!(a.state.channels[0].channel.id, room);
    let join = |pw: &str| Command::JoinLocked {
        channel: room,
        password: pw.into(),
    };
    assert!(
        b.result(Uuid::new_v4(), Command::Join { channel: room })
            .await?
            .is_some()
    );
    assert!(b.result(Uuid::new_v4(), join("wrong")).await?.is_some());
    assert!(
        a.result(
            Uuid::new_v4(),
            Command::Move {
                member: b.state.me.clone(),
                channel: room
            }
        )
        .await?
        .is_some()
    );
    b.command(join(secret)).await?;
    assert_eq!(b.state.room, Some(room));
    assert!(a.result(Uuid::new_v4(), join(secret)).await?.is_some());
    a.command(enable_chat()).await?;
    a.command(text_channel("Search", Role::Guest)).await?;
    let text_id = a
        .state
        .channels
        .iter()
        .find(|v| v.channel.name == "Search")
        .unwrap()
        .channel
        .id;
    b.command(open_text(text_id)).await?;
    for text in ["普通文字", "第1组 %_ Ready", "第2组 ready"] {
        b.command(Command::Say {
            channel: text_id,
            text: text.into(),
            reply_to: None,
        })
        .await?;
    }
    let search = |q: &str| Command::SearchHistory {
        scope: Default::default(),
        channel: text_id,
        query: q.into(),
        before: None,
    };
    assert!(a.result(Uuid::new_v4(), search("ready")).await?.is_some());
    b.command(search("READY")).await?;
    assert!(b.frames.iter().any(
        |frame| matches!(frame, ServerFrame::SearchResults {messages, ..} if messages.len()==2)
    ));
    b.command(search("%_")).await?;
    assert!(b.frames.iter().any(
        |frame| matches!(frame, ServerFrame::SearchResults {messages, ..} if messages.len()==1)
    ));
    server.shutdown().await;
    task.await?;
    drop((server, a, b));
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let mut a = Client::open(&addr, "Alice", &alice, &pin).await?;
    assert_eq!(a.state.channels[0].channel.id, room);
    let tools = a.state.tools.as_ref().unwrap();
    assert_eq!(tools.announcement, "今晚八点集合");
    assert_eq!(tools.locked, vec![room]);
    let (peer, state) =
        Peer::connect_with_session(&addr, "Bob", &bob, Some(&pin), None, Some(room)).await?;
    assert_eq!(state.room, None);
    drop(peer);
    a.command(join(secret)).await?;
    a.command(save(Some(room), Some(""))).await?;
    assert!(a.state.tools.as_ref().unwrap().locked.is_empty());
    a.command(Command::Join {
        channel: DEFAULT_VOICE,
    })
    .await?;
    a.command(Command::Join { channel: room }).await?;
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn directed_voice_isolated_from_room_and_rechecked_on_every_packet() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = &server.fingerprint;
    let mut a = Client::open(&addr, "A", &Identity::generate()?, pin).await?;
    let mut b = Client::open(&addr, "B", &Identity::generate()?, pin).await?;
    let mut c = Client::open(&addr, "C", &Identity::generate()?, pin).await?;
    let bid = b.state.me.clone();
    let commander = Command::SetCommander { enabled: true };
    let priority = Command::SetPriority {
        member: bid.clone(),
        enabled: true,
    };
    let targets = |voices, commanders| Command::SetWhisperTargets {
        targets: WhisperTargets { voices, commanders },
    };
    assert!(b.result(Uuid::new_v4(), commander.clone()).await?.is_some());
    assert!(b.result(Uuid::new_v4(), priority.clone()).await?.is_some());
    assert!(
        b.result(Uuid::new_v4(), targets(vec![], true))
            .await?
            .is_some()
    );
    a.command(Command::ClaimOwner {
        token: server.owner_token.clone().unwrap(),
    })
    .await?;
    a.command(new_room("二组语音", ChannelLifetime::Permanent, None))
        .await?;
    let room_b = a
        .state
        .channels
        .iter()
        .find(|v| v.channel.name == "二组语音")
        .unwrap()
        .channel
        .id;
    a.command(Command::Join {
        channel: DEFAULT_VOICE,
    })
    .await?;
    c.command(Command::Join {
        channel: DEFAULT_VOICE,
    })
    .await?;
    a.command(Command::SetRole {
        member: bid.clone(),
        role: Role::Member,
    })
    .await?;
    a.command(priority).await?;
    b.command(Command::Join { channel: room_b }).await?;
    b.command(commander).await?;
    let voice = |s: &Snapshot| s.members.iter().find(|m| m.id == s.me).unwrap().voice_id;
    let b_voice = voice(&b.state);
    a.update(|s| s.tools.as_ref().unwrap().commanders.contains(&b_voice))
        .await?;
    assert!(a.state.tools.as_ref().unwrap().priority.contains(&b_voice));
    let old = a.state.epoch;
    a.command(targets(vec![b_voice], false)).await?;
    let whisper = |sender: &Client, epoch| {
        sender.peer.connection.send_datagram(
            Voice {
                epoch,
                speaker: WHISPER_BIT,
                sequence: 4,
                opus: vec![0xf8, 0xff, 0xfe].into(),
            }
            .encode(),
        )
    };
    whisper(&a, old)?;
    b.silent().await;
    whisper(&a, a.state.epoch)?;
    assert_eq!(b.hear().await?.speaker, voice(&a.state) | WHISPER_BIT);
    c.silent().await;
    a.voice(a.state.epoch, 5)?;
    assert_eq!(c.hear().await?.speaker, voice(&a.state));
    b.silent().await;
    a.command(targets(vec![], true)).await?;
    whisper(&a, a.state.epoch)?;
    b.hear().await?;
    b.command(Command::SetAudio {
        mic_muted: false,
        deafened: true,
    })
    .await?;
    whisper(&a, a.state.epoch)?;
    b.silent().await;
    b.command(Command::SetAudio {
        mic_muted: false,
        deafened: false,
    })
    .await?;
    a.command(Command::SetRole {
        member: bid,
        role: Role::Guest,
    })
    .await?;
    assert!(a.state.tools.as_ref().unwrap().commanders.is_empty());
    whisper(&a, a.state.epoch)?;
    b.silent().await;
    c.silent().await;
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn explicit_mail_is_scoped_to_recipient_and_survives_reconnect() -> Result<()> {
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = &server.fingerprint;
    let bob = Identity::generate()?;
    let mut a = Client::open(&addr, "A", &Identity::generate()?, pin).await?;
    let mut b = Client::open(&addr, "B", &bob, pin).await?;
    let bid = b.state.me.clone();
    let aid = a.state.me.clone();
    assert!(
        b.result(
            Uuid::new_v4(),
            Command::SendMail {
                member: aid.clone(),
                text: "visitor".into()
            }
        )
        .await?
        .is_some()
    );
    a.command(Command::ClaimOwner {
        token: server.owner_token.clone().unwrap(),
    })
    .await?;
    a.command(enable_chat()).await?;
    a.command(Command::Whisper {
        member: bid.clone(),
        text: "online only".into(),
    })
    .await?;
    b.peer.connection.close(0u8.into(), b"leave");
    drop(b);
    a.update(|s| s.members.len() == 1).await?;
    let mail = Command::SendMail {
        member: bid,
        text: "明天见".into(),
    };
    let key = Uuid::new_v4();
    assert!(a.result(key, mail.clone()).await?.is_none());
    assert!(a.result(key, mail).await?.is_none());
    assert!(
        a.result(
            Uuid::new_v4(),
            Command::SendMail {
                member: Identity::generate()?.fingerprint(),
                text: "x".into()
            }
        )
        .await?
        .is_some()
    );
    let mut b = Client::open(&addr, "Bob", &bob, pin).await?;
    let ServerFrame::Mailbox { letters } = b.read().await? else {
        panic!("missing inbox")
    };
    assert_eq!(letters.len(), 1);
    assert_eq!(letters[0].text, "明天见");
    assert!(!letters[0].read);
    let id = letters[0].id;
    assert!(
        a.result(Uuid::new_v4(), Command::DeleteMail { id })
            .await?
            .is_some()
    );
    b.command(Command::ReadMail { id }).await?;
    assert!(
        b.frames.iter().any(
            |f| matches!(f,ServerFrame::Mailbox{letters} if letters.len()==1 && letters[0].read)
        )
    );
    b.command(Command::DeleteMail { id }).await?;
    assert!(
        b.frames
            .iter()
            .any(|f| matches!(f,ServerFrame::Mailbox{letters} if letters.is_empty()))
    );
    server.shutdown().await;
    task.await?;
    Ok(())
}

/// Loopback routing load, separate from device latency, codec quality and WAN tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "explicit 32-client QUIC load test"]
async fn loopback_32_clients_four_speakers() -> Result<()> {
    use std::collections::HashSet;
    use tokio::{
        task::JoinSet,
        time::{Instant, MissedTickBehavior},
    };
    const CLIENTS: usize = 32;
    const SENDERS: usize = 4;
    const FRAMES: u32 = 100;
    let test = tempfile::tempdir()?;
    let (server, task) = start(test.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let mut clients = Vec::with_capacity(CLIENTS);
    for index in 0..CLIENTS {
        let mut client = Client::open(
            &addr,
            &format!("client-{index}"),
            &Identity::generate()?,
            &server.fingerprint,
        )
        .await?;
        client
            .command(Command::Join {
                channel: DEFAULT_VOICE,
            })
            .await?;
        clients.push(client);
    }
    for client in &mut clients {
        client.update(|s| s.members.len() == CLIENTS).await?;
        client.frames.clear();
    }
    let voices: Vec<_> = clients
        .iter()
        .map(|client| {
            client
                .state
                .members
                .iter()
                .find(|m| m.id == client.state.me)
                .unwrap()
                .voice_id
        })
        .collect();
    let mut listeners = JoinSet::new();
    for (index, client) in clients.iter().enumerate() {
        let connection = client.peer.connection.clone();
        let epoch = client.state.epoch;
        let allowed: HashSet<_> = voices[..SENDERS]
            .iter()
            .filter(|id| **id != voices[index])
            .copied()
            .collect();
        listeners.spawn(async move {
            let expected = allowed.len() * FRAMES as usize;
            let mut received = HashSet::with_capacity(expected);
            let deadline = Instant::now() + Duration::from_secs(5);
            while received.len() < expected {
                let Ok(data) = tokio::time::timeout_at(deadline, connection.read_datagram()).await
                else {
                    break;
                };
                let packet = Voice::decode(data?).expect("decodable voice packet");
                assert_eq!(packet.epoch, epoch);
                assert!(allowed.contains(&packet.speaker));
                assert!(packet.sequence < FRAMES);
                assert!(received.insert((packet.speaker, packet.sequence)));
            }
            Ok::<_, anyhow::Error>((received.len(), expected))
        });
    }
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(MissedTickBehavior::Burst);
    let started = Instant::now();
    for sequence in 0..FRAMES {
        tick.tick().await;
        for client in &clients[..SENDERS] {
            // Match the payload size of 28 kbit/s at 20 ms per frame.
            client.peer.connection.send_datagram(
                Voice {
                    epoch: client.state.epoch,
                    speaker: 0,
                    sequence,
                    opus: vec![0; 70].into(),
                }
                .encode(),
            )?;
        }
    }
    let mut received = 0;
    let mut expected = 0;
    while let Some(result) = listeners.join_next().await {
        let (arrived, total) = result??;
        received += arrived;
        expected += total;
    }
    println!(
        "32 clients / 4 senders: received {received}/{expected} datagrams in {:?}",
        started.elapsed()
    );
    assert_eq!(expected, SENDERS * (CLIENTS - 1) * FRAMES as usize);
    assert_eq!(
        received, expected,
        "loopback delivery under this load was incomplete"
    );
    server.shutdown().await;
    task.await?;
    Ok(())
}
#[tokio::test]
async fn text_channels_are_lazy_scoped_and_survive_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (server, task) = start(dir.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let owner = Identity::generate()?;
    let member = Identity::generate()?;
    let mut a = Client::open(&addr, "Ada", &owner, &pin).await?;
    let mut b = Client::open(&addr, "Ben", &member, &pin).await?;
    let mut c = Client::open(&addr, "Cat", &Identity::generate()?, &pin).await?;
    a.command(Command::ClaimOwner {
        token: server.owner_token.clone().unwrap(),
    })
    .await?;
    assert_eq!(a.state.chat, ChatPolicy::default());
    assert!(a.state.chat.text);
    assert!(a.state.unread.iter().all(|v| v.unread == 0));
    a.command(Command::Join {
        channel: DEFAULT_VOICE,
    })
    .await?;
    let disabled = ChatPolicy {
        text: false,
        ..Default::default()
    };
    a.command(Command::ConfigureChat { policy: disabled })
        .await?;
    for command in [
        text_channel("Off", Role::Guest),
        Command::Whisper {
            member: b.state.me.clone(),
            text: "disabled".into(),
        },
        Command::Say {
            channel: DEFAULT_VOICE,
            text: "disabled".into(),
            reply_to: None,
        },
    ] {
        assert!(a.result(Uuid::new_v4(), command).await?.is_some());
    }
    assert!(b.result(Uuid::new_v4(), enable_chat()).await?.is_some());
    let enabled = ChatPolicy {
        voice: true,
        direct: true,
        mail: true,
        text: true,
        search: true,
        burst: 30,
        ..a.state.chat
    };
    a.command(Command::ConfigureChat { policy: enabled })
        .await?;
    a.command(Command::SetRole {
        member: b.state.me.clone(),
        role: Role::Member,
    })
    .await?;
    a.command(text_channel("Team", Role::Member)).await?;
    let channel = a
        .state
        .channels
        .iter()
        .find(|v| v.channel.name == "Team")
        .unwrap()
        .channel
        .id;
    let epoch = a.state.epoch;
    assert!(
        a.result(Uuid::new_v4(), Command::Join { channel })
            .await?
            .is_some()
    );
    assert!(
        c.result(Uuid::new_v4(), open_text(channel))
            .await?
            .is_some()
    );
    assert!(c.state.unread.iter().all(|v| v.channel != channel));
    a.command(open_text(channel)).await?;
    assert_eq!((a.state.epoch, a.state.room), (epoch, Some(DEFAULT_VOICE)));
    a.command(Command::Say {
        channel: DEFAULT_VOICE,
        text: "volatile sentinel".into(),
        reply_to: None,
    })
    .await?;
    b.command(Command::Join {
        channel: DEFAULT_VOICE,
    })
    .await?;
    for i in 0..23 {
        a.command(Command::Say {
            channel,
            text: format!("hello {i} 🙂"),
            reply_to: None,
        })
        .await?;
    }
    b.command(Command::CloseText).await?;
    assert!(
        b.frames
            .iter()
            .any(|f| matches!(f,ServerFrame::TextState{state} if state.unread==23))
    );
    assert!(
        !b.frames
            .iter()
            .any(|f| matches!(f, ServerFrame::History { .. } | ServerFrame::Message { .. }))
    );
    c.command(Command::CloseText).await?;
    assert!(
        !c.frames
            .iter()
            .any(|f| matches!(f, ServerFrame::TextState { .. }))
    );
    b.command(open_text(channel)).await?;
    let page = |frames: &[ServerFrame]| {
        frames
            .iter()
            .rev()
            .find_map(|f| {
                if let ServerFrame::History { messages, more, .. } = f {
                    Some((messages.clone(), *more))
                } else {
                    None
                }
            })
            .unwrap()
    };
    let (recent, more) = page(&b.frames);
    assert!(more);
    assert_eq!(recent.len(), 20);
    assert_eq!(recent[0].text, "hello 3 🙂");
    assert_eq!(b.state.room, Some(DEFAULT_VOICE));
    assert!(b.state.tools.as_ref().unwrap().sync_history);
    let cached = |known| Command::SyncHistory {
        channel,
        before: None,
        known,
    };
    let tags: Vec<_> = recent.iter().map(Message::cache_tag).collect();
    assert!(
        c.result(Uuid::new_v4(), cached(tags.clone()))
            .await?
            .is_some()
    );
    b.command(Command::CloseText).await?;
    b.command(cached(tags.clone())).await?;
    assert!(b.frames.iter().any(|f|matches!(f,ServerFrame::HistoryDelta{reused,messages,more:true,..} if reused.len()==20 && messages.is_empty())));
    let mut stale = tags;
    stale[0] = "0".repeat(64);
    b.command(cached(stale)).await?;
    assert!(b.frames.iter().any(|f|matches!(f,ServerFrame::HistoryDelta{reused,messages,..} if reused.len()==19 && messages.len()==1 && messages[0].id==recent[0].id)));
    b.command(Command::History {
        channel,
        before: Some(recent[0].id),
    })
    .await?;
    let (earlier, more) = page(&b.frames);
    assert!(!more);
    assert_eq!(earlier.len(), 3);
    assert!(earlier[2].id < recent[0].id);
    assert!(
        b.result(
            Uuid::new_v4(),
            Command::ReadText {
                channel,
                through: i64::MAX
            }
        )
        .await?
        .is_some()
    );
    b.command(Command::ReadText {
        channel,
        through: recent[18].id,
    })
    .await?;
    b.command(Command::CloseText).await?;
    a.command(Command::Say {
        channel,
        text: "after close".into(),
        reply_to: None,
    })
    .await?;
    b.command(Command::CloseText).await?;
    assert!(
        !b.frames
            .iter()
            .any(|f| matches!(f, ServerFrame::Message { .. }))
    );
    let mut policy = a.state.chat;
    policy.per_channel = 5;
    policy.characters = 12;
    policy.search = false;
    a.command(Command::ConfigureChat { policy }).await?;
    assert!(
        a.result(Uuid::new_v4(), Command::ConfigureChat { policy })
            .await?
            .is_some()
    );
    assert!(
        a.result(
            Uuid::new_v4(),
            Command::Say {
                channel,
                text: "超".repeat(13),
                reply_to: None,
            }
        )
        .await?
        .is_some()
    );
    assert!(
        a.result(
            Uuid::new_v4(),
            Command::SearchHistory {
                scope: Default::default(),
                channel,
                query: "hello".into(),
                before: None
            }
        )
        .await?
        .is_some()
    );
    server.shutdown().await;
    task.await?;
    drop((server, a, b, c));
    {
        let db = rusqlite::Connection::open(dir.path().join("community.sqlite3"))?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM messages WHERE channel=2 OR text='volatile sentinel'",
                [],
                |r| r.get::<_, u32>(0)
            )?,
            0
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, u32>(0))?,
            5
        );
    }
    let (server, task) = start(dir.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let mut b = Client::open(&addr, "Ben", &member, &pin).await?;
    assert_eq!(
        b.state
            .unread
            .iter()
            .find(|v| v.channel == channel)
            .unwrap()
            .unread,
        2
    );
    b.command(open_text(channel)).await?;
    assert_eq!(page(&b.frames).0.len(), 5);
    let mut a = Client::open(&addr, "Ada", &owner, &pin).await?;
    a.command(Command::SetRole {
        member: b.state.me.clone(),
        role: Role::Guest,
    })
    .await?;
    assert!(
        b.result(Uuid::new_v4(), open_text(channel))
            .await?
            .is_some()
    );
    assert!(b.state.unread.iter().all(|v| v.channel != channel));
    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn server_starts_with_text_and_voice_enters_without_voice_and_protects_last_text_channel()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let (server, task) = start(dir.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let owner_id = Identity::generate()?;
    let guest_id = Identity::generate()?;

    let mut owner = Client::open(&addr, "Owner", &owner_id, &pin).await?;
    let mut guest = Client::open(&addr, "Guest", &guest_id, &pin).await?;

    // Fresh server seeds exactly one main text channel and one voice channel.
    assert_eq!(owner.state.channels.len(), 2);
    let first = &owner.state.channels[0].channel;
    let second = &owner.state.channels[1].channel;
    assert_eq!(first.id, DEFAULT_TEXT);
    assert!(first.text_only && !first.category);
    assert_eq!(second.id, DEFAULT_VOICE);
    assert!(!second.text_only && !second.category);

    // Entering the server does not auto-join voice.
    assert_eq!(owner.state.room, None);
    assert_eq!(guest.state.room, None);
    assert!(owner.state.members.iter().all(|m| m.room.is_none()));

    // Users can immediately open and chat in the main text channel without joining voice.
    owner.command(open_text(DEFAULT_TEXT)).await?;
    guest.command(open_text(DEFAULT_TEXT)).await?;
    owner
        .command(Command::Say {
            channel: DEFAULT_TEXT,
            text: "欢迎进入主文字频道".into(),
            reply_to: None,
        })
        .await?;
    guest
        .expect(|f| matches!(f, ServerFrame::Message { message } if message.channel == DEFAULT_TEXT && message.text == "欢迎进入主文字频道"))
        .await?;
    assert_eq!(owner.state.room, None);

    // Users can join voice on demand and leave voice without disconnecting.
    owner
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    assert_eq!(owner.state.room, Some(DEFAULT_VOICE));
    owner.command(Command::LeaveVoice).await?;
    assert_eq!(owner.state.room, None);

    // Deleting the last remaining text channel is refused.
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    let err = owner
        .result(
            Uuid::new_v4(),
            Command::DeleteChannel {
                channel: DEFAULT_TEXT,
                recursive: false,
            },
        )
        .await?
        .expect("must reject deleting last text channel");
    assert!(err.contains("最后一个文字频道"));

    // Creating a second text channel inside a category allows deleting the original one.
    owner
        .command(Command::SaveChannel {
            password: None,
            channel: None,
            parent: None,
            name: "文字分组".into(),
            topic: String::new(),
            capacity: 0,
            access: Access::default(),
            lifetime: None,
            description: None,
            category: Some(true),
            text_only: None,
            voice_kbps: None,
        })
        .await?;
    let cat = owner
        .state
        .channels
        .iter()
        .find(|v| v.channel.name == "文字分组")
        .unwrap()
        .channel
        .id;
    owner
        .command(Command::SaveChannel {
            password: None,
            channel: None,
            parent: Some(cat),
            name: "备用文字".into(),
            topic: String::new(),
            capacity: 0,
            access: Access::default(),
            lifetime: None,
            description: None,
            category: None,
            text_only: Some(true),
            voice_kbps: None,
        })
        .await?;
    let backup_text = owner
        .state
        .channels
        .iter()
        .find(|v| v.channel.name == "备用文字")
        .unwrap()
        .channel
        .id;
    owner
        .command(Command::DeleteChannel {
            channel: DEFAULT_TEXT,
            recursive: false,
        })
        .await?;
    assert!(
        owner
            .state
            .channels
            .iter()
            .all(|v| v.channel.id != DEFAULT_TEXT)
    );

    // Now backup_text is the last text channel: both direct delete and recursive parent delete fail.
    assert!(
        owner
            .result(
                Uuid::new_v4(),
                Command::DeleteChannel {
                    channel: backup_text,
                    recursive: false,
                },
            )
            .await?
            .is_some()
    );
    let rec_err = owner
        .result(
            Uuid::new_v4(),
            Command::DeleteChannel {
                channel: cat,
                recursive: true,
            },
        )
        .await?
        .expect("must reject recursive delete removing last text channel");
    assert!(rec_err.contains("最后一个文字频道"));

    // Adding another text channel unlocks recursive delete of cat.
    owner.command(text_channel("新大厅", Role::Guest)).await?;
    owner
        .command(Command::DeleteChannel {
            channel: cat,
            recursive: true,
        })
        .await?;
    assert!(
        owner
            .state
            .channels
            .iter()
            .all(|v| ![cat, backup_text].contains(&v.channel.id))
    );

    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn hierarchical_channel_drag_placement_and_validation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (server, task) = start(dir.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let owner_id = Identity::generate()?;
    let guest_id = Identity::generate()?;

    let mut owner = Client::open(&addr, "Owner", &owner_id, &pin).await?;
    let mut guest = Client::open(&addr, "Guest", &guest_id, &pin).await?;
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;

    owner
        .command(Command::SaveChannel {
            password: None,
            channel: None,
            parent: None,
            name: "分组A".into(),
            topic: String::new(),
            capacity: 0,
            access: Access::default(),
            lifetime: None,
            description: None,
            category: Some(true),
            text_only: None,
            voice_kbps: None,
        })
        .await?;
    owner
        .command(Command::SaveChannel {
            password: None,
            channel: None,
            parent: None,
            name: "机密分组".into(),
            topic: String::new(),
            capacity: 0,
            access: Access {
                view: Some(Role::Member),
                ..Default::default()
            },
            lifetime: None,
            description: None,
            category: Some(true),
            text_only: None,
            voice_kbps: None,
        })
        .await?;
    owner
        .command(new_room("语音1", ChannelLifetime::Permanent, None))
        .await?;
    owner
        .command(new_room("语音2", ChannelLifetime::Permanent, None))
        .await?;
    owner.command(text_channel("文字1", Role::Guest)).await?;

    let id_of = |s: &Snapshot, name: &str| {
        s.channels
            .iter()
            .find(|v| v.channel.name == name)
            .unwrap()
            .channel
            .id
    };
    let cat = id_of(&owner.state, "分组A");
    let secret = id_of(&owner.state, "机密分组");
    let v1 = id_of(&owner.state, "语音1");
    let v2 = id_of(&owner.state, "语音2");
    let t1 = id_of(&owner.state, "文字1");

    // Nest v1 into cat, insert v2 before v1, insert t1 after v2 -> [v2, t1, v1].
    owner
        .command(Command::OrderChannel {
            channel: v1,
            direction: ChannelOrder::Place {
                parent: Some(cat),
                anchor: ChannelAnchor::End,
            },
        })
        .await?;
    owner
        .command(Command::OrderChannel {
            channel: v2,
            direction: ChannelOrder::Place {
                parent: Some(cat),
                anchor: ChannelAnchor::Before(v1),
            },
        })
        .await?;
    owner
        .command(Command::OrderChannel {
            channel: t1,
            direction: ChannelOrder::Place {
                parent: Some(cat),
                anchor: ChannelAnchor::After(v2),
            },
        })
        .await?;
    let children_of = |s: &Snapshot, parent: Option<ChannelId>| -> Vec<ChannelId> {
        s.channels
            .iter()
            .filter(|v| v.channel.parent == parent)
            .map(|v| v.channel.id)
            .collect()
    };
    assert_eq!(children_of(&owner.state, Some(cat)), vec![v2, t1, v1]);

    // Reject placing parent inside itself or its own descendant (cycle protection).
    assert!(
        owner
            .result(
                Uuid::new_v4(),
                Command::OrderChannel {
                    channel: cat,
                    direction: ChannelOrder::Place {
                        parent: Some(v1),
                        anchor: ChannelAnchor::End,
                    },
                },
            )
            .await?
            .is_some()
    );
    assert!(
        owner
            .result(
                Uuid::new_v4(),
                Command::OrderChannel {
                    channel: cat,
                    direction: ChannelOrder::Place {
                        parent: Some(cat),
                        anchor: ChannelAnchor::End,
                    },
                },
            )
            .await?
            .is_some()
    );

    // Reject placing permanent channel under a temporary channel.
    owner
        .command(new_room("临时房", ChannelLifetime::Temporary, None))
        .await?;
    let temp = id_of(&owner.state, "临时房");
    assert!(
        owner
            .result(
                Uuid::new_v4(),
                Command::OrderChannel {
                    channel: v2,
                    direction: ChannelOrder::Place {
                        parent: Some(temp),
                        anchor: ChannelAnchor::End,
                    },
                },
            )
            .await?
            .is_some()
    );
    owner.command(Command::LeaveVoice).await?;

    // Outdent t1 back to root start.
    owner
        .command(Command::OrderChannel {
            channel: t1,
            direction: ChannelOrder::Place {
                parent: None,
                anchor: ChannelAnchor::Start,
            },
        })
        .await?;
    assert_eq!(children_of(&owner.state, None)[0], t1);
    assert_eq!(children_of(&owner.state, Some(cat)), vec![v2, v1]);

    // Reparenting an occupied voice channel under a restricted parent enforces inherited ACLs.
    guest.command(Command::Join { channel: v1 }).await?;
    assert_eq!(guest.state.room, Some(v1));
    owner
        .command(Command::OrderChannel {
            channel: v1,
            direction: ChannelOrder::Place {
                parent: Some(secret),
                anchor: ChannelAnchor::End,
            },
        })
        .await?;
    guest
        .update(|s| s.room.is_none() && s.channels.iter().all(|v| v.channel.id != v1))
        .await?;

    // Hierarchy and sibling positions persist across server restart.
    drop((owner, guest));
    server.shutdown().await;
    task.await?;
    drop(server);

    let (server, task) = start(dir.path(), "127.0.0.1:0".parse()?).await?;
    let owner = Client::open(&server.local_addr()?.to_string(), "Owner", &owner_id, &pin).await?;
    assert_eq!(children_of(&owner.state, None)[0], t1);
    assert_eq!(children_of(&owner.state, Some(cat)), vec![v2]);
    assert_eq!(children_of(&owner.state, Some(secret)), vec![v1]);

    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn offline_roster_allows_first_mail_without_a_dm_and_excludes_guests_as_viewers() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let (s, task) = start(dir.path(), "127.0.0.1:0".parse()?).await?;
    let addr = s.local_addr()?.to_string();
    let bob = Identity::generate()?;
    let b = Client::open(&addr, "Recipient", &bob, &s.fingerprint).await?;
    drop(b);
    let mut owner = Client::open(&addr, "Host", &Identity::generate()?, &s.fingerprint).await?;
    owner
        .command(Command::ClaimOwner {
            token: s.owner_token.clone().unwrap(),
        })
        .await?;
    assert!(owner.state.tools.as_ref().unwrap().offline.is_empty());
    owner.command(enable_chat()).await?;
    owner
        .update(|s| {
            s.tools.as_ref().unwrap().offline.iter().any(|u| {
                u.id == bob.fingerprint() && u.name == "Recipient" && u.last_seen.is_some()
            })
        })
        .await?;
    assert_eq!(owner.state.members.len(), 1);
    let guest = Client::open(&addr, "Guest", &Identity::generate()?, &s.fingerprint).await?;
    assert!(guest.state.tools.as_ref().unwrap().offline.is_empty());
    owner
        .command(Command::SendMail {
            member: bob.fingerprint(),
            text: "first offline note".into(),
        })
        .await?;
    let mut b = Client::open(&addr, "Back", &bob, &s.fingerprint).await?;
    owner
        .update(|s| s.members.iter().any(|u| u.id == bob.fingerprint()))
        .await?;
    assert!(
        !owner
            .state
            .tools
            .as_ref()
            .unwrap()
            .offline
            .iter()
            .any(|u| u.id == bob.fingerprint())
    );
    b.expect(|e|matches!(e,ServerFrame::Mailbox{letters} if letters.len()==1&&letters[0].text=="first offline note")).await?;
    let before_leave = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    drop(b);
    owner
        .update(|s| {
            s.tools.as_ref().unwrap().offline.iter().any(|u| {
                u.id == bob.fingerprint()
                    && u.last_seen.is_some_and(|seen| seen >= before_leave - 2)
            })
        })
        .await?;

    // Owner and Admin can manage offline members (SetRole, Mute, Ban) respecting role hierarchy.
    let admin_id = Identity::generate()?;
    let mut admin = Client::open(&addr, "Admin", &admin_id, &s.fingerprint).await?;
    owner
        .command(Command::SetRole {
            member: admin_id.fingerprint(),
            role: Role::Admin,
        })
        .await?;
    admin
        .update(|s| {
            s.members
                .iter()
                .any(|m| m.id == admin_id.fingerprint() && m.role == Role::Admin)
        })
        .await?;
    // Admin can promote and mute offline guest Bob.
    admin
        .command(Command::SetRole {
            member: bob.fingerprint(),
            role: Role::Member,
        })
        .await?;
    admin
        .command(Command::Mute {
            member: bob.fingerprint(),
            muted: true,
        })
        .await?;
    owner
        .update(|s| {
            s.tools
                .as_ref()
                .unwrap()
                .offline
                .iter()
                .any(|u| u.id == bob.fingerprint() && u.role == Role::Member && u.server_muted)
        })
        .await?;
    // Owner disconnects; Admin must NOT be able to demote or ban offline Owner.
    let owner_fp = owner.state.me.clone();
    drop(owner);
    admin
        .update(|s| {
            s.tools
                .as_ref()
                .unwrap()
                .offline
                .iter()
                .any(|u| u.id == owner_fp && u.role == Role::Owner)
        })
        .await?;
    assert!(
        admin
            .command(Command::SetRole {
                member: owner_fp.clone(),
                role: Role::Guest,
            })
            .await
            .is_err()
    );
    assert!(
        admin
            .command(Command::Ban {
                member: owner_fp.clone(),
                reason: "nope".into(),
            })
            .await
            .is_err()
    );
    // Admin can ban offline Member Bob, immediately removing Bob from offline directory.
    admin
        .command(Command::Ban {
            member: bob.fingerprint(),
            reason: "offline rule".into(),
        })
        .await?;
    admin
        .update(|s| {
            !s.tools
                .as_ref()
                .unwrap()
                .offline
                .iter()
                .any(|u| u.id == bob.fingerprint())
        })
        .await?;
    assert!(
        Client::open(&addr, "BannedBob", &bob, &s.fingerprint)
            .await
            .is_err()
    );
    s.shutdown().await;
    task.abort();
    Ok(())
}

#[tokio::test]
async fn text_channel_sender_unread_never_flashes_and_quote_recall_works() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (server, task) = start(dir.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();
    let owner_id = Identity::generate()?;
    let guest_id = Identity::generate()?;

    let mut owner = Client::open(&addr, "Owner", &owner_id, &pin).await?;
    let mut guest = Client::open(&addr, "Guest", &guest_id, &pin).await?;
    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    owner
        .command(Command::ConfigureChat {
            policy: ChatPolicy {
                search: true,
                ..owner.state.chat
            },
        })
        .await?;
    owner.command(open_text(DEFAULT_TEXT)).await?;
    owner.frames.clear();

    // Owner sends a message: owner must receive TextState with unread == 0 (never flashes 1!),
    // whereas guest (who has not read the channel) receives unread == 1.
    owner
        .command(Command::Say {
            channel: DEFAULT_TEXT,
            text: "第一条测试消息".into(),
            reply_to: None,
        })
        .await?;
    let msg1 = owner
        .frames
        .iter()
        .find_map(|f| match f {
            ServerFrame::Message { message } if message.text == "第一条测试消息" => {
                Some(message.clone())
            }
            _ => None,
        })
        .expect("expected first message frame");
    assert!(
        owner.frames.iter().all(|f| !matches!(
            f,
            ServerFrame::TextState { state } if state.channel == DEFAULT_TEXT && state.unread > 0
        )),
        "sender must never receive non-zero unread for own sent message: {:?}",
        owner.frames
    );
    guest
        .expect(|f| {
            matches!(
                f,
                ServerFrame::TextState { state } if state.channel == DEFAULT_TEXT && state.unread == 1
            )
        })
        .await?;

    // Guest opens the text channel and quotes owner's message.
    guest.command(open_text(DEFAULT_TEXT)).await?;
    guest
        .command(Command::Say {
            channel: DEFAULT_TEXT,
            text: "收到，引用回复测试".into(),
            reply_to: Some(msg1.id),
        })
        .await?;
    owner
        .expect(|f| {
            matches!(
                f,
                ServerFrame::Message { message } if message.text == "收到，引用回复测试"
            )
        })
        .await?;
    let reply_msg = owner
        .frames
        .iter()
        .find_map(|f| match f {
            ServerFrame::Message { message } if message.text == "收到，引用回复测试" => {
                Some(message.clone())
            }
            _ => None,
        })
        .expect("expected reply message frame");
    let reply = reply_msg.reply.expect("reply metadata must be populated");
    assert_eq!(reply.id, msg1.id);
    assert_eq!(reply.name, "Owner");
    assert_eq!(reply.excerpt, "第一条测试消息");
    assert!(!reply.recalled);

    // Guest cannot recall Owner's message.
    let deny = guest
        .result(
            Uuid::new_v4(),
            Command::RecallMessage {
                channel: DEFAULT_TEXT,
                message_id: msg1.id,
            },
        )
        .await?
        .expect("guest must not recall owner's message");
    assert!(deny.contains("无权撤回"));

    // Owner recalls their own message: both clients receive MessageRecalled,
    // history marks it recalled & scrubs the quote excerpt, search excludes it,
    // and quoting the recalled message is rejected.
    owner
        .command(Command::RecallMessage {
            channel: DEFAULT_TEXT,
            message_id: msg1.id,
        })
        .await?;
    guest
        .expect(|f| {
            matches!(
                f,
                ServerFrame::MessageRecalled {
                    channel: DEFAULT_TEXT,
                    message_id,
                    by_admin: false,
                } if *message_id == msg1.id
            )
        })
        .await?;

    let quote_recalled_err = guest
        .result(
            Uuid::new_v4(),
            Command::Say {
                channel: DEFAULT_TEXT,
                text: "不应引用已撤回".into(),
                reply_to: Some(msg1.id),
            },
        )
        .await?
        .expect("quoting recalled message must fail");
    assert!(quote_recalled_err.contains("已撤回"));

    // Reload history and verify tombstone + scrubbed quote.
    guest.frames.clear();
    guest.command(open_text(DEFAULT_TEXT)).await?;
    let hist = guest
        .frames
        .iter()
        .find_map(|f| match f {
            ServerFrame::History { messages, .. } => Some(messages.clone()),
            _ => None,
        })
        .expect("history frame");
    let reloaded_orig = hist.iter().find(|m| m.id == msg1.id).unwrap();
    assert!(reloaded_orig.recalled && !reloaded_orig.recalled_by_admin);
    assert!(reloaded_orig.text.is_empty());
    let reloaded_reply = hist.iter().find(|m| m.id == reply_msg.id).unwrap();
    let scrubbed = reloaded_reply.reply.as_ref().unwrap();
    assert!(scrubbed.recalled && scrubbed.excerpt.is_empty());

    // Search must not match recalled message.
    guest.frames.clear();
    guest
        .command(Command::SearchHistory {
            scope: Default::default(),
            channel: DEFAULT_TEXT,
            query: "第一条测试".into(),
            before: None,
        })
        .await?;
    let search_hits = guest
        .frames
        .iter()
        .find_map(|f| match f {
            ServerFrame::SearchResults { messages, .. } => Some(messages.len()),
            _ => None,
        })
        .unwrap_or_default();
    assert_eq!(search_hits, 0);

    // Owner (admin) can recall Guest's message with by_admin == true.
    owner
        .command(Command::RecallMessage {
            channel: DEFAULT_TEXT,
            message_id: reply_msg.id,
        })
        .await?;
    guest
        .expect(|f| {
            matches!(
                f,
                ServerFrame::MessageRecalled {
                    channel: DEFAULT_TEXT,
                    message_id,
                    by_admin: true,
                } if *message_id == reply_msg.id
            )
        })
        .await?;

    server.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test]
async fn member_connection_info_telemetry_and_strict_fingerprint_isolation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (server, task) = start(dir.path(), "127.0.0.1:0".parse()?).await?;
    let addr = server.local_addr()?.to_string();
    let pin = server.fingerprint.clone();

    let owner_id = Identity::generate()?;
    let admin_id = Identity::generate()?;
    let member_id = Identity::generate()?;
    let guest_id = Identity::generate()?;

    let mut owner = Client::open(&addr, "Owner", &owner_id, &pin).await?;
    let mut admin = Client::open(&addr, "Admin", &admin_id, &pin).await?;
    let mut member = Client::open(&addr, "Member", &member_id, &pin).await?;
    let mut guest = Client::open(&addr, "Guest", &guest_id, &pin).await?;

    owner
        .command(Command::ClaimOwner {
            token: server.owner_token.clone().unwrap(),
        })
        .await?;
    owner
        .command(Command::SetRole {
            member: admin_id.fingerprint(),
            role: Role::Admin,
        })
        .await?;
    owner
        .command(Command::SetRole {
            member: member_id.fingerprint(),
            role: Role::Member,
        })
        .await?;

    async fn inspect(client: &mut Client, target: String) -> Result<MemberConnectionInfo> {
        client.frames.clear();
        client
            .command(Command::GetMemberConnectionInfo {
                member: target.clone(),
            })
            .await?;
        let info = client
            .frames
            .iter()
            .find_map(|f| match f {
                ServerFrame::MemberConnectionInfo { info } if info.member == target => {
                    Some((**info).clone())
                }
                _ => None,
            })
            .expect("expected MemberConnectionInfo response");
        Ok(info)
    }

    // 1. Owner sees EVERY member's fingerprint and client address (including self and Owner/Admin/Member/Guest).
    for target in [
        owner_id.fingerprint(),
        admin_id.fingerprint(),
        member_id.fingerprint(),
        guest_id.fingerprint(),
    ] {
        let info = inspect(&mut owner, target.clone()).await?;
        assert_eq!(info.identity_fingerprint.as_deref(), Some(target.as_str()));
        assert!(info.client_address.is_some());
        assert!(info.total.packets_in > 0);
        assert!(info.control.packets_out > 0);
        assert!(info.quota.chat_burst_limit > 0);
        assert!(info.quota.current_mtu > 0);
    }

    // 2. Admin MUST NEVER see Owner's identity fingerprint (or IP), but CAN see Admin/Member/Guest.
    let admin_views_owner = inspect(&mut admin, owner_id.fingerprint()).await?;
    assert_eq!(
        admin_views_owner.identity_fingerprint, None,
        "Admin must NEVER receive Owner's identity fingerprint"
    );
    assert_eq!(admin_views_owner.client_address, None);

    for target in [
        admin_id.fingerprint(),
        member_id.fingerprint(),
        guest_id.fingerprint(),
    ] {
        let info = inspect(&mut admin, target.clone()).await?;
        assert_eq!(info.identity_fingerprint.as_deref(), Some(target.as_str()));
        assert!(info.client_address.is_some());
    }

    // 3. Member and Guest MUST NEVER see ANY identity fingerprint (even their own),
    // and only see their own client address.
    let member_self = inspect(&mut member, member_id.fingerprint()).await?;
    assert_eq!(member_self.identity_fingerprint, None);
    assert!(member_self.client_address.is_some());
    let member_other = inspect(&mut member, owner_id.fingerprint()).await?;
    assert_eq!(member_other.identity_fingerprint, None);
    assert_eq!(member_other.client_address, None);

    let guest_self = inspect(&mut guest, guest_id.fingerprint()).await?;
    assert_eq!(guest_self.identity_fingerprint, None);
    assert!(guest_self.client_address.is_some());
    let guest_other = inspect(&mut guest, member_id.fingerprint()).await?;
    assert_eq!(guest_other.identity_fingerprint, None);
    assert_eq!(guest_other.client_address, None);

    // 4. Voice packets + simulated sequence gap track speech packets, bytes, and loss;
    // ReportTelemetry updates client-side loss and file bandwidth without resetting idle time.
    member
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    owner
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    let member_epoch = member.state.epoch;
    member.voice(member_epoch, 0)?;
    member.voice(member_epoch, 1)?;
    member.voice(member_epoch, 4)?; // 2 packets lost (seq 2, 3)
    for _ in 0..3 {
        let _ = owner.hear().await?;
    }
    member
        .command(Command::ReportTelemetry {
            telemetry: ClientTelemetry {
                sent_packets: 100,
                lost_packets: 10,
                voice_rx_packets: 98,
                voice_rx_lost: 2,
                file_bps_in: 4096,
                file_bps_out: 2048,
                file_bytes_in: 120_000,
                file_bytes_out: 64_000,
            },
        })
        .await?;

    let member_stats = inspect(&mut owner, member_id.fingerprint()).await?;
    assert_eq!(member_stats.speech.packets_out, 3);
    assert!(member_stats.speech.bytes_out >= 60);
    assert!(
        member_stats.speech.loss_out_pct > 35.0 && member_stats.speech.loss_out_pct < 45.0,
        "expected ~40% uplink voice loss for 2 lost out of 5, got {}",
        member_stats.speech.loss_out_pct
    );
    assert!(
        member_stats.speech.loss_in_pct > 1.5 && member_stats.speech.loss_in_pct < 2.5,
        "expected ~2% downlink voice loss, got {}",
        member_stats.speech.loss_in_pct
    );
    assert!(
        member_stats.total.loss_out_pct > 9.5 && member_stats.total.loss_out_pct < 10.5,
        "expected ~10% outgoing path loss, got {}",
        member_stats.total.loss_out_pct
    );
    assert_eq!(member_stats.file_bps_in, 4096);
    assert_eq!(member_stats.file_bps_out, 2048);
    assert_eq!(member_stats.quota.file_bytes_in, 120_000);
    assert_eq!(member_stats.quota.file_bytes_out, 64_000);

    let owner_stats = inspect(&mut owner, owner_id.fingerprint()).await?;
    assert_eq!(owner_stats.speech.packets_in, 3);
    assert!(owner_stats.speech.bytes_in >= 60);

    // 5. Idle timer advances across ReportTelemetry, GetMemberConnectionInfo, and idempotent SetAudio.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    member
        .command(Command::SetAudio {
            mic_muted: false,
            deafened: false,
        })
        .await?;
    member
        .command(Command::ReportTelemetry {
            telemetry: ClientTelemetry::default(),
        })
        .await?;
    let idle_before = inspect(&mut owner, member_id.fingerprint())
        .await?
        .idle_secs;
    assert!(
        idle_before >= 1,
        "idempotent SetAudio & telemetry must not reset idle_secs (got {idle_before})"
    );
    // Real activity resets idle_secs back to 0.
    member
        .command(Command::SetAudio {
            mic_muted: true,
            deafened: false,
        })
        .await?;
    let idle_after = inspect(&mut owner, member_id.fingerprint())
        .await?
        .idle_secs;
    assert_eq!(idle_after, 0, "real audio mute toggle must reset idle_secs");

    server.shutdown().await;
    task.await?;
    Ok(())
}
