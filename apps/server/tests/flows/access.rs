use super::*;

async fn codes(c: &mut Client, count: u16) -> Result<Vec<String>> {
    let id = Uuid::new_v4();
    assert!(
        c.result(
            id,
            Command::CreateInvites {
                count,
                valid_minutes: 60
            }
        )
        .await?
        .is_none()
    );
    let Some(ServerFrame::InvitesCreated {
        codes, expires_at, ..
    }) = c
        .frames
        .iter()
        .find(|e| matches!(e,ServerFrame::InvitesCreated{request,..} if *request==id))
    else {
        anyhow::bail!("missing batch")
    };
    assert!(*expires_at > chrono::Utc::now().timestamp() + 3500);
    Ok(codes.clone())
}
async fn login(
    addr: &str,
    pin: &str,
    id: &Identity,
    code: &str,
) -> std::result::Result<(Peer, Snapshot), ConnectError> {
    Peer::connect_with_invite(
        addr,
        "tester",
        id,
        Some(pin),
        None,
        Some(DEFAULT_VOICE),
        Some(code),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn password_and_invitation_are_independent() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (s, task) = start(root.path(), "127.0.0.1:0".parse()?).await?;
    let pin = &s.fingerprint;
    let addr = s.local_addr()?.to_string();
    let mut owner = Client::open(&addr, "owner", &Identity::generate()?, pin).await?;
    owner
        .command(Command::ClaimOwner {
            token: s.owner_token.clone().unwrap(),
        })
        .await?;
    owner
        .command(Command::SetInviteOnly { enabled: true })
        .await?;
    owner
        .command(Command::SetServerPassword {
            password: Some("test-password".to_owned()),
        })
        .await?;
    let batch = codes(&mut owner, 2).await?;
    let a = Identity::generate()?;
    let b = Identity::generate()?;
    let connect = |id, password, invite| {
        Peer::connect_with_invite(&addr, "new", id, Some(pin), Some(password), None, invite)
    };
    assert!(connect(&a, "wrong", Some(&batch[0])).await.is_err());
    assert!(connect(&a, "test-password", None).await.is_err());
    let first = connect(&a, "test-password", Some(&batch[0])).await?;
    drop(first);
    let returning = connect(&a, "test-password", Some(&batch[1])).await?;
    let _second = connect(&b, "test-password", Some(&batch[1])).await?;
    drop(returning);
    s.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn invites_are_atomic_private_and_persistent() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bind = "127.0.0.1:0".parse()?;
    let (s, task) = start(root.path(), bind).await?;
    let pin = s.fingerprint.clone();
    let addr = s.local_addr()?.to_string();
    let mut owner = Client::open(&addr, "owner", &Identity::generate()?, &pin).await?;
    owner
        .command(Command::ClaimOwner {
            token: s.owner_token.clone().unwrap(),
        })
        .await?;
    let mut admin = Client::open(&addr, "admin", &Identity::generate()?, &pin).await?;
    assert!(
        admin
            .command(Command::CreateInvites {
                count: 1,
                valid_minutes: 60
            })
            .await
            .is_err()
    );
    assert!(
        admin
            .command(Command::ListInvites { before: None })
            .await
            .is_err()
    );
    owner
        .command(Command::SetRole {
            member: admin.state.me.clone(),
            role: Role::Admin,
        })
        .await?;
    for cmd in [
        Command::SetTextTransport {
            transport: TextTransport::Wss,
        },
        Command::SetVoiceEnabled { enabled: false },
        Command::SetInviteOnly { enabled: true },
    ] {
        assert!(admin.command(cmd).await.is_err());
    }
    owner
        .command(Command::SetInviteOnly { enabled: true })
        .await?;
    admin.update(|s| s.access.invite_only).await?;
    let batch = codes(&mut admin, 500).await?;
    assert_eq!(
        batch.iter().collect::<std::collections::HashSet<_>>().len(),
        500
    );
    for c in &batch {
        assert_eq!(c.len(), 16);
        assert!(
            c.bytes().all(|b| b.is_ascii_alphanumeric())
                && c.bytes().any(|b| b.is_ascii_uppercase())
                && c.bytes().any(|b| b.is_ascii_lowercase())
                && c.bytes().any(|b| b.is_ascii_digit())
        );
    }
    owner
        .command(Command::SetMaxSessions { max_sessions: 2 })
        .await?;
    assert!(
        !owner
            .frames
            .iter()
            .any(|e| matches!(e, ServerFrame::InvitesCreated { .. }))
    );
    let a = Identity::generate()?;
    let b = Identity::generate()?;
    assert!(
        login(&addr, &pin, &a, &batch[0])
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("已满")
    );
    owner
        .command(Command::SetMaxSessions { max_sessions: 64 })
        .await?;
    assert!(
        login(&addr, &pin, &a, "")
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("邀请码")
    );
    assert!(
        login(&addr, &pin, &a, &batch[0].to_ascii_lowercase())
            .await
            .is_err()
    );
    let (one, two) = tokio::join!(
        login(&addr, &pin, &a, &batch[0]),
        login(&addr, &pin, &b, &batch[0])
    );
    assert_ne!(one.is_ok(), two.is_ok());
    let returning = if one.is_ok() { &a } else { &b };
    owner.command(Command::ListInvites { before: None }).await?;
    let inventory = owner
        .frames
        .iter()
        .rev()
        .find_map(|e| match e {
            ServerFrame::InviteInventory { inventory, .. } => Some(inventory),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (
            inventory.available,
            inventory.redeemed,
            inventory.items.len()
        ),
        (499, 1, 25)
    );
    assert!(inventory.next.is_some());
    let last = batch.last().unwrap();
    let id = inventory.items[0].id.clone();
    assert!(last.ends_with(&inventory.items[0].suffix));
    assert!(!serde_json::to_string(inventory)?.contains(last));
    admin.command(Command::RevokeInvite { id }).await?;
    assert!(
        login(&addr, &pin, &Identity::generate()?, last)
            .await
            .is_err()
    );
    drop((one, two, owner, admin));
    s.shutdown().await;
    task.await?;
    drop(s);
    let db = rusqlite::Connection::open(root.path().join("community.sqlite3"))?;
    let expire = ring::digest::digest(&ring::digest::SHA256, batch[1].as_bytes());
    assert_eq!(
        db.execute(
            "UPDATE invitations SET expires=1 WHERE digest=?1",
            [expire.as_ref()]
        )?,
        1
    );
    drop(db);
    let (s, task) = start(root.path(), bind).await?;
    let addr = s.local_addr()?.to_string();
    let _back = Client::open(&addr, "returning", returning, &pin).await?;
    let fresh = Identity::generate()?;
    for code in ["", &batch[0], &batch[1]] {
        assert!(login(&addr, &pin, &fresh, code).await.is_err());
    }
    let _new = login(&addr, &pin, &fresh, &batch[2]).await?;
    s.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wss_origin_pin_voice_toggle_and_chat() -> Result<()> {
    let root = tempfile::tempdir()?;
    let bind = "127.0.0.1:0".parse()?;
    let (s, task) = start(root.path(), bind).await?;
    let pin = s.fingerprint.clone();
    let addr = s.local_addr()?.to_string();
    let key = Identity::generate()?;
    let second = Identity::generate()?;
    let mut owner = Client::open(&addr, "owner", &key, &pin).await?;
    owner
        .command(Command::ClaimOwner {
            token: s.owner_token.clone().unwrap(),
        })
        .await?;
    owner.command(enable_chat()).await?;
    owner
        .command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    owner
        .command(Command::SetVoiceEnabled { enabled: false })
        .await?;
    owner
        .update(|s| !s.access.voice_enabled && s.room.is_none())
        .await?;
    assert!(
        owner
            .command(Command::Join {
                channel: DEFAULT_VOICE
            })
            .await
            .is_err()
    );
    owner
        .command(Command::SetInviteOnly { enabled: true })
        .await?;
    let batch = codes(&mut owner, 1).await?;
    owner
        .command(Command::SetTextTransport {
            transport: TextTransport::Wss,
        })
        .await?;
    owner
        .update(|s| {
            s.active_transport == TextTransport::Quic
                && s.access.text_transport == TextTransport::Wss
        })
        .await?;
    drop(owner);
    s.shutdown().await;
    task.await?;
    drop(s);

    let (s, task) = start(root.path(), bind).await?;
    assert!(s.is_wss());
    let _free = tokio::net::UdpSocket::bind(s.local_addr()?).await?;
    let addr = format!("wss://{}", s.local_addr()?);
    assert!(
        matches!(Peer::connect(&addr,"owner",&key,None).await,Err(ConnectError::TrustRequired{fingerprint}) if fingerprint==pin)
    );
    assert!(matches!(
        Peer::connect(&addr, "owner", &key, Some(&"0".repeat(64))).await,
        Err(ConnectError::PinMismatch { .. })
    ));
    let mut owner = Client::open(&addr, "owner", &key, &pin).await?;
    assert!(
        owner.state.active_transport == TextTransport::Wss && !owner.state.access.voice_enabled
    );
    let rejected = login(&addr, &pin, &second, "").await.err().unwrap();
    assert!(rejected.to_string().contains("邀请码"), "{rejected}");
    let (peer, state) = login(&addr, &pin, &second, &batch[0]).await?;
    assert_eq!(state.room, None);
    let mut other = Client {
        peer,
        state,
        frames: Vec::new(),
    };
    owner.command(open_text(DEFAULT_TEXT)).await?;
    other.command(open_text(DEFAULT_TEXT)).await?;
    owner
        .command(Command::Say {
            channel: DEFAULT_TEXT,
            text: "WSS 中的文字".into(),
            reply_to: None,
        })
        .await?;
    other
        .expect(|f| matches!(f,ServerFrame::Message{message} if message.text=="WSS 中的文字"))
        .await?;
    owner
        .command(Command::SetVoiceEnabled { enabled: true })
        .await?;
    for c in [&mut owner, &mut other] {
        c.command(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
        c.update(|s| s.room == Some(DEFAULT_VOICE)).await?;
    }
    owner.voice(owner.state.epoch, 1)?;
    assert_eq!(other.hear().await?.sequence, 1);
    let epoch = owner.state.epoch;
    owner
        .command(Command::SetVoiceEnabled { enabled: false })
        .await?;
    other
        .update(|s| s.room.is_none() && !s.access.voice_enabled)
        .await?;
    owner.voice(epoch, 2)?;
    other.silent().await;
    owner
        .command(Command::SetInviteOnly { enabled: false })
        .await?;
    let _new = Client::open(&addr, "new", &Identity::generate()?, &pin).await?;
    drop((owner, other, _new));
    s.shutdown().await;
    task.await?;
    drop(s);
    Server::set_text_transport(root.path(), TextTransport::Quic)?;
    let s = Server::open(root.path(), bind)?;
    assert!(!s.is_wss());
    s.shutdown().await;
    Ok(())
}
