use super::*;
use anyhow::ensure;

fn config(cmd: R2Command) -> FileRequest {
    FileRequest::R2(Box::new(cmd))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_owner_only_and_unconfigured_fallback() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (s, server) = start(temp.path(), "127.0.0.1:0").await?;
    let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    let status = a.inspect().await?.r2.unwrap();
    assert!(
        !status.configured
            && !status.online
            && !status.settings.keep_local
            && !status.settings.private
    );
    let mut settings = R2Settings {
        bucket: "test-only".into(),
        capacity_mib: 1,
        endpoint: "0".repeat(32),
        ..Default::default()
    };
    let keys = R2Credentials {
        access_key: "1".repeat(32),
        secret: "2".repeat(64),
    };
    let save = |s| {
        config(R2Command::Save {
            settings: s,
            credentials: Some(keys.clone()),
        })
    };
    assert!(b.cmd(save(settings.clone())).await.is_err());
    assert!(b.cmd(config(R2Command::Check)).await.is_err());
    assert!(!temp.path().join("r2.credentials").exists());
    let mut missing_cap = settings.clone();
    missing_cap.capacity_mib = 0;
    assert!(a.cmd(save(missing_cap)).await.is_err());
    let mut bad = settings.clone();
    bad.endpoint = "http://127.0.0.1".into();
    assert!(a.cmd(save(bad)).await.is_err());
    a.cmd(save(settings.clone())).await?;
    assert!(a.cmd(save(settings.clone())).await.is_err());
    let a1 = a.inspect().await?;
    assert!(!serde_json::to_string(&a1)?.contains(&keys.secret));
    assert!(a1.r2.as_ref().unwrap().configured);
    assert!(!a1.r2.unwrap().online);
    #[cfg(windows)]
    assert!(
        !std::fs::read(temp.path().join("r2.credentials"))?
            .windows(keys.secret.len())
            .any(|w| w == keys.secret.as_bytes())
    );
    settings.revision += 1;
    a.cmd(config(R2Command::Save {
        settings,
        credentials: None,
    }))
    .await?;
    a.cmd(config(R2Command::Disable { revision: 2 })).await?;
    let mut p = Policy {
        enabled: true,
        store: true,
        documents: true,
        downloads: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let path = temp.path().join("local.bin");
    let body = b"normal path";
    std::fs::write(&path, body)?;
    let f = describe(&path, Target::Room(3), Route::Upload, String::new()).await?;
    let req = a.control.publish(f.clone(), path)?;
    a.result(req).await?;
    a.finish(f.id).await?;
    let card = b.card(f.id).await?;
    let target = temp.path().join("received.bin");
    let req = b.control.receive(&card, target.clone())?;
    b.result(req).await?;
    b.finish(f.id).await?;
    assert_eq!(std::fs::read(target)?, body);
    assert_eq!(a.inspect().await?.day_out, body.len() as u64);
    a.cmd(config(R2Command::Clear { revision: 3 })).await?;
    assert!(!temp.path().join("r2.credentials").exists());
    s.shutdown().await;
    server.abort();
    Ok(())
}

fn test_credentials() -> Result<R2Credentials> {
    let text = std::fs::read_to_string(std::env::var("PIGEON_R2_KEY_FILE")?)?;
    let field = |name: &str| -> Result<String> {
        text.lines()
            .find(|s| s.contains(name))
            .and_then(|s| s.split('`').nth(1))
            .map(|s| s.trim().to_owned())
            .context("missing R2 S3 credentials")
    };
    Ok(R2Credentials {
        access_key: field("访问密钥ID")?,
        secret: field("机密访问密钥")?,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "explicit R2 integration: one random disposable object, requires a dedicated test bucket or authorized prefix"]
async fn live_r2_round_trip() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("server");
    let (s, server) = start(&root, "127.0.0.1:0").await?;
    let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    let mut p = Policy {
        enabled: true,
        store: true,
        documents: true,
        downloads: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let settings = R2Settings {
        endpoint: std::env::var("PIGEON_R2_ENDPOINT")?,
        bucket: std::env::var("PIGEON_R2_BUCKET")?,
        prefix: format!("pigeonchat-test/{}", Uuid::new_v4()),
        enabled: true,
        url_seconds: 30,
        capacity_mib: 1,
        ..Default::default()
    };
    a.cmd(config(R2Command::Save {
        settings,
        credentials: Some(test_credentials()?),
    }))
    .await?;
    for _ in 0..45 {
        let st = a.inspect().await?.r2.unwrap();
        if st.online {
            break;
        }
        ensure!(st.checking, "R2 preflight failed: {}", st.error);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    ensure!(
        a.inspect().await?.r2.unwrap().online,
        "R2 preflight timeout"
    );
    println!("R2 bucket check passed");
    let src = temp.path().join("tiny.bin");
    let mut body = vec![
        0;
        if std::env::var_os("PIGEON_R2_BENCH").is_some() {
            1024 * 1024
        } else {
            16
        }
    ];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut body).unwrap();
    std::fs::write(&src, &body)?;
    let start = std::time::Instant::now();
    let f = describe(&src, Target::Room(3), Route::Upload, String::new()).await?;
    let prepared = start.elapsed();
    let req = a.control.publish(f.clone(), src)?;
    a.result(req).await?;
    let outcome = async {
        a.finish(f.id).await?;
        let published = start.elapsed();
        let activity = a.inspect().await?;
        println!(
            "bytes={}, prepare={prepared:?}, publish={published:?}, server_body_in={}",
            body.len(),
            activity.day_in
        );
        ensure!(
            activity.day_in == 0,
            "server downloaded a body for checksum verification"
        );
        let st = activity.r2.unwrap();
        ensure!(
            st.stored == 1 && st.bytes == body.len() as u64,
            "R2 upload fell back to local storage"
        );
        ensure!(
            std::fs::read_dir(root.join("attachments/objects"))?
                .next()
                .is_none(),
            "unexpected local body"
        );
        ensure!(
            std::fs::read_dir(root.join("attachments/incoming"))?
                .next()
                .is_none(),
            "unexpected local partial"
        );
        let sidecar = std::fs::read_dir(root.join("attachments/checksums"))?
            .next()
            .context("no checksum")??;
        ensure!(
            std::fs::read_to_string(sidecar.path())? == f.sha256,
            "bad checksum file"
        );
        println!("upload verified, only SHA-256 stored");
        let card = b.card(f.id).await?;
        let target = temp.path().join("received.bin");
        let download = std::time::Instant::now();
        let req = b.control.receive(&card, target.clone())?;
        b.result(req).await?;
        b.finish(f.id).await?;
        println!("download={:?}", download.elapsed());
        ensure!(std::fs::read(target)? == body, "download differs");
        // An unsolicited usage update may precede the inspect response in the
        // owner's queue while the receiver is still completing its download.
        let mut activity = a.inspect().await?;
        for _ in 0..10 {
            if activity.r2.as_ref().is_some_and(|r| r.downloads == 1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            activity = a.inspect().await?;
        }
        let usage = activity.r2.unwrap();
        println!(
            "server_body_out={}, offloaded={}, downloads={}",
            activity.day_out, usage.offloaded, usage.downloads
        );
        ensure!(
            activity.day_out == 0 && usage.downloads == 1 && usage.offloaded == body.len() as u64,
            "R2 direct download was not used"
        );
        println!("R2 direct download verified, server payload egress 0");
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if let Err(error) = &outcome {
        println!("R2 round trip failed before cleanup: {error}");
    }
    let _ = a.cmd(FileRequest::Remove { id: f.id }).await;
    let mut cleared = false;
    for _ in 0..130 {
        let st = a.inspect().await?.r2.unwrap();
        if st.pending == 0 && st.stored == 0 {
            cleared = true;
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    ensure!(cleared, "R2 cleanup not acknowledged");
    println!("R2 cleanup ledger clear");
    s.shutdown().await;
    server.abort();
    outcome
}
