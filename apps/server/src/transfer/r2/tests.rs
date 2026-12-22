use super::*;

fn config() -> Config {
    Config {
        settings: R2Settings {
            enabled: true,
            endpoint: format!("{}.r2.cloudflarestorage.com", "a".repeat(32)),
            bucket: "test-bucket".into(),
            capacity_mib: 1,
            ..Default::default()
        },
        keys: R2Credentials {
            access_key: "b".repeat(32),
            secret: "c".repeat(64),
        },
        skew: 0,
    }
}

#[test]
fn cap_survives_prefix_changes_restarts_and_pending_deletes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    crate::Store::open(&dir.path().join("community.sqlite3"), 7)?;
    let (v, _) = Vault::open(dir.path(), 7)?;
    let mut cfg = config();
    let mut cloud = Cloud::open(dir.path(), &v);
    let object = |prefix: &str| format!("{prefix}/{}", Uuid::new_v4());
    let blob = Uuid::new_v4();
    let key = object("one");
    assert!(!reserve_object(&v, &cfg, &key, blob, mib(1) + 1)?);
    assert!(reserve_object(&v, &cfg, &key, blob, mib(1) - 1)?);
    cfg.settings.prefix = "two".into();
    assert!(reserve_object(&v, &cfg, &object("two"), Uuid::new_v4(), 1)?);
    assert!(!reserve_object(
        &v,
        &cfg,
        &object("two"),
        Uuid::new_v4(),
        1
    )?);
    persist(&cloud.path, &cfg)?;
    cloud.config = Some(cfg);
    assert_eq!(cloud.status(&v).allocated, mib(1));
    drop(v);
    let (v, _) = Vault::open(dir.path(), 7)?;
    let cloud = Cloud::open(dir.path(), &v);
    let cfg = cloud.config.as_ref().unwrap();
    assert_eq!(cloud.status(&v).pending, 2);
    assert!(!reserve_object(&v, cfg, &object("two"), Uuid::new_v4(), 1)?);
    v.db.execute("DELETE FROM file_r2 WHERE object=?1", [key])?;
    assert!(reserve_object(
        &v,
        cfg,
        &object("two"),
        Uuid::new_v4(),
        mib(1) - 1
    )?);
    Ok(())
}

#[test]
fn cloud_retention_reopens_with_only_checksum_or_opt_in_body() -> Result<()> {
    for keep_local in [false, true] {
        let dir = tempfile::tempdir()?;
        crate::Store::open(&dir.path().join("community.sqlite3"), 7)?;
        let (mut v, p) = Vault::open(dir.path(), 7)?;
        let mut cloud = Cloud::open(dir.path(), &v);
        let mut cfg = config();
        cfg.settings.keep_local = keep_local;
        let id = Uuid::new_v4();
        let bytes = b"test";
        let size = bytes.len() as u64;
        let sha256 = hex::encode(ring::digest::digest(&ring::digest::SHA256, bytes));
        let card = Card {
            sender: "alice".into(),
            author: "Alice".into(),
            created: now(),
            expires: now() + 100,
            file: Offer {
                id,
                target: Target::Room(3),
                route: Route::Upload,
                name: "test.bin".into(),
                size,
                sha256: sha256.clone(),
                caption: String::new(),
                width: None,
                height: None,
            },
            unavailable: None,
        };
        v.reserve_for(card, &p, !keep_local)?;
        let blob = v.records[&id].blob;
        let key = format!("test/{}", Uuid::new_v4());
        assert!(reserve_object(&v, &cfg, &key, blob, size)?);
        cloud.config = Some(cfg);
        if keep_local {
            fs::write(v.path(blob, false), bytes)?;
        }
        let obj = Object {
            url: R2Url(String::new()),
            key,
            keep_local,
            verified: Arc::new(AtomicBool::new(true)),
            deadline: 90,
            checksum: true,
            revision: 0,
        };
        v.commit(id, &p, Some(&obj))?;
        drop(v);
        let (mut v, _) = Vault::open(dir.path(), 7)?;
        let checksum = dir
            .path()
            .join("attachments/checksums")
            .join(format!("{blob}.sha256"));
        assert_eq!(v.cloud_only.contains(&blob), !keep_local);
        assert!(!v.path(blob, false).exists());
        if keep_local {
            assert_eq!(fs::read(v.path(blob, true))?, bytes);
        } else {
            assert_eq!(fs::read_to_string(&checksum)?, sha256);
            assert!(!v.path(blob, true).exists());
        }
        assert_eq!(cloud.status(&v).stored, 1);
        // Backups contain the index and the selected local representation,
        // never the bucket secret. Verification is fully offline.
        crate::Settings::load(dir.path())?;
        fs::write(dir.path().join("tls.json"), b"{}")?;
        persist(&cloud.path, cloud.config.as_ref().unwrap())?;
        let backup = dir.path().join("backup");
        crate::Server::backup_full(dir.path(), &backup)?;
        assert!(!backup.join("r2.credentials").exists());
        crate::Server::verify_storage(&backup)?;
        if !keep_local {
            let sidecar = backup
                .join("attachments/checksums")
                .join(format!("{blob}.sha256"));
            assert_eq!(fs::read_to_string(&sidecar)?, sha256);
            fs::write(sidecar, "0".repeat(64))?;
            assert!(crate::Server::verify_storage(&backup).is_err());
        }
        v.remove(id)?;
        assert!(!checksum.exists() && !v.path(blob, true).exists());
        assert_eq!(cloud.status(&v).pending, 1);
        assert_eq!(cloud.status(&v).allocated, size);
    }
    Ok(())
}
