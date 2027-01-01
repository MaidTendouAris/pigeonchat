use super::{
    Upgrade, build_info,
    bundle::{self, hash},
    console::{self, regular},
    free_space, local_asset, new_directory, run,
};
use anyhow::{Context, Result, bail, ensure};
use pigeon_protocol::ServerBuild;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};
use tempfile::TempPath;

#[derive(Serialize, Deserialize)]
struct Record {
    previous: ServerBuild,
    previous_sha256: String,
    next: ServerBuild,
    next_sha256: String,
    fingerprint: String,
    snapshot: SnapshotHashes,
    timestamp: u64,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct SnapshotHashes {
    database: String,
    settings: String,
    tls: String,
}

fn snapshot_hashes(path: &Path) -> Result<SnapshotHashes> {
    Ok(SnapshotHashes {
        database: hash(&path.join("community.sqlite3"))?,
        settings: hash(&path.join("server.json"))?,
        tls: hash(&path.join("tls.json"))?,
    })
}

fn previous_exe(dir: &Path) -> PathBuf {
    dir.join(format!("pigeon-server{}", std::env::consts::EXE_SUFFIX))
}

fn parent(path: &Path) -> Result<PathBuf> {
    let dir = path.parent().context("Missing parent directory")?;
    Ok(if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    }
    .canonicalize()?)
}

// Never recurse into links, even in an administrator-provided backup.
fn tree(source: &Path, copy_to: Option<&Path>) -> Result<u64> {
    ensure!(
        source.symlink_metadata()?.is_dir(),
        "Expected a regular directory"
    );
    if let Some(dest) = copy_to {
        new_directory(dest)?;
    }
    let mut bytes = 0u64;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let dest = copy_to.map(|p| p.join(entry.file_name()));
        let count = if entry.file_type()?.is_dir() {
            tree(&path, dest.as_deref())?
        } else {
            let size = regular(&path)?;
            if let Some(to) = dest {
                ensure!(fs::copy(&path, to)? == size, "Incomplete backup file");
            }
            size
        };
        bytes = bytes.saturating_add(count);
    }
    Ok(bytes)
}

fn fingerprint(path: &Path) -> Result<String> {
    #[derive(Deserialize)]
    struct Identity {
        certificate: Vec<u8>,
    }
    let identity: Identity = serde_json::from_slice(&fs::read(path.join("tls.json"))?)?;
    Ok(hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        &identity.certificate,
    )))
}

fn require_snapshot(path: &Path, expected: &str) -> Result<()> {
    for name in [
        "backup.complete",
        "server.json",
        "tls.json",
        "community.sqlite3",
    ] {
        ensure!(
            regular(&path.join(name))? > 0,
            "Full backup is missing {name}"
        );
    }
    ensure!(
        fingerprint(path)? == expected,
        "TLS fingerprint mismatch in backup"
    );
    Ok(())
}

fn prepare_exe(source: &Path, server: &Path, expected: &str) -> Result<TempPath> {
    let mut file = tempfile::Builder::new()
        .prefix(".pigeon-server-")
        .suffix(std::env::consts::EXE_SUFFIX)
        .tempfile_in(parent(server)?)?;
    std::io::copy(&mut File::open(source)?, &mut file)?;
    file.as_file().sync_all()?;
    let path = file.into_temp_path();
    ensure!(
        hash(&path)? == expected,
        "Copied server binary failed verification"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = server.metadata()?.permissions().mode() & 0o777;
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    }
    Ok(path)
}

fn stopped(data: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(data.join("update.lock"))?;
    lock.try_lock()
        .context("The server is still running or another maintenance task is active")?;
    ensure!(
        data.join("maintenance.request").is_file(),
        "Run 'drain' and wait for the server to exit first"
    );
    Ok(lock)
}

pub(super) fn upgrade(options: Upgrade, apply: bool) -> Result<()> {
    let Upgrade {
        trust,
        server,
        data,
        stage,
        backup,
    } = options;
    regular(&server)?;
    let server = server.canonicalize()?;
    let data = data.canonicalize()?;
    let stage = stage.canonicalize()?;
    let dest = parent(&backup)?;
    ensure!(
        !backup.try_exists()? && backup.file_name().is_some(),
        "The backup path already exists or is invalid"
    );
    ensure!(
        !server.starts_with(&data)
            && !server.starts_with(&stage)
            && !dest.starts_with(&data)
            && !dest.starts_with(&stage)
            && !stage.starts_with(&data)
            && !data.starts_with(&stage),
        "Keep server, data, staging and backup paths separate"
    );
    ensure!(
        data.join("community.sqlite3").is_file(),
        "Invalid server data directory"
    );
    let _lock = if apply { Some(stopped(&data)?) } else { None };
    let current = build_info(&server)?;
    let name = local_asset()?;
    let binary = stage.join(name);
    let manifest = bundle::verify(
        &trust,
        &current,
        &binary,
        &stage.join(format!("{name}.update.json")),
    )?;
    let required = tree(&data, None)?
        .saturating_mul(2)
        .saturating_add(regular(&server)?)
        .saturating_add(manifest.bytes)
        .saturating_add(64 * 1024 * 1024);
    ensure!(
        free_space(&dest)? > required && free_space(&parent(&server)?)? > manifest.bytes,
        "Insufficient free disk space"
    );
    println!(
        "{} -> {} | Protocol v{} | Reserve {} MiB for backup and test startup",
        current.release,
        manifest.build.release,
        current.protocol,
        required.div_ceil(1024 * 1024)
    );
    if !apply {
        println!(
            "Confirm client compatibility and disable automatic restart. Run 'drain', wait for all users to disconnect and the server to exit, then run 'apply'."
        );
        return Ok(());
    }
    let candidate = prepare_exe(&binary, &server, &manifest.sha256)?;
    ensure!(
        build_info(&candidate)? == manifest.build,
        "Server build does not match the signed manifest"
    );
    let previous_sha256 = hash(&server)?;
    let fingerprint = fingerprint(&data)?;
    new_directory(&backup)?;
    let old = previous_exe(&backup);
    fs::copy(&server, &old)?;
    ensure!(
        hash(&old)? == previous_sha256,
        "Failed to back up the installed server binary"
    );
    let snapshot = backup.join("data");
    run(&server, Some(&data), "backup-full", Some(&snapshot))?;
    require_snapshot(&snapshot, &fingerprint)?;
    let record = Record {
        previous: current,
        previous_sha256,
        next: manifest.build,
        next_sha256: manifest.sha256,
        fingerprint,
        snapshot: snapshot_hashes(&snapshot)?,
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
    };
    {
        let scratch = tempfile::tempdir_in(&backup)?;
        let copy = scratch.path().join("trial");
        tree(&snapshot, Some(&copy))?;
        let output = run(&candidate, Some(&copy), "check-backup", None)?;
        ensure!(
            std::str::from_utf8(&output)?.trim() == record.fingerprint,
            "TLS fingerprint mismatch during test startup"
        );
    }
    ensure!(
        hash(&server)? == record.previous_sha256
            && hash(&candidate)? == record.next_sha256
            && data.join("maintenance.request").is_file(),
        "Server binary or maintenance flag changed during the upgrade"
    );
    // Never mark a failed trial as a usable recovery point.
    let mut journal = File::create_new(backup.join("upgrade.json"))?;
    serde_json::to_writer_pretty(&mut journal, &record)?;
    journal.sync_all()?;
    // Only now touch the installed binary. The live database is never opened by the candidate.
    candidate
        .persist(&server)
        .context("Replacement failed. Keep the server stopped and check permissions.")?;
    if hash(&server).ok().as_ref() != Some(&record.next_sha256) {
        prepare_exe(&old, &server, &record.previous_sha256)?
            .persist(&server)
            .context("Restore failed. Run 'rollback'.")?;
        bail!(
            "Verification failed after replacement. The previous server binary has been restored."
        );
    }
    println!(
        "Upgrade complete. Backup saved to {}. Run 'resume', restart with the original arguments and verify the TLS fingerprint {}.",
        console::ascii(backup.display()),
        record.fingerprint
    );
    Ok(())
}

pub(super) fn rollback(backup: &Path, out: &Path) -> Result<()> {
    let backup = backup.canonicalize()?;
    ensure!(
        !parent(out)?.starts_with(&backup),
        "The restore directory cannot be inside the backup"
    );
    let record: Record = serde_json::from_slice(&fs::read(backup.join("upgrade.json"))?)?;
    let old = previous_exe(&backup);
    let snapshot = backup.join("data");
    ensure!(
        regular(&old)? > 0 && hash(&old)? == record.previous_sha256,
        "Previous server binary failed verification"
    );
    require_snapshot(&snapshot, &record.fingerprint)?;
    ensure!(
        snapshot_hashes(&snapshot)? == record.snapshot,
        "The database, configuration or certificate in the backup has changed"
    );
    new_directory(out)?;
    tree(&snapshot, Some(&out.join("data")))?;
    require_snapshot(&out.join("data"), &record.fingerprint)?;
    ensure!(
        snapshot_hashes(&out.join("data"))? == record.snapshot,
        "Restored data failed verification"
    );
    fs::copy(&old, previous_exe(out))?;
    ensure!(
        hash(&previous_exe(out))? == record.previous_sha256,
        "Restored server binary failed verification"
    );
    println!(
        "Exported server {} and backup data to {}. Stop the live server and assess any changes made since the backup before starting from the new directory.",
        record.previous.release,
        console::ascii(out.display())
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lock_requires_marker_and_excludes_competing_updates() -> Result<()> {
        let t = tempfile::tempdir()?;
        assert!(stopped(t.path()).is_err());
        fs::write(t.path().join("maintenance.request"), [])?;
        let first = stopped(t.path())?;
        assert!(stopped(t.path()).is_err());
        drop(first);
        stopped(t.path())?;
        Ok(())
    }
    #[test]
    fn incomplete_or_existing_snapshots_are_never_reused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        assert!(tree(path, Some(path)).is_err());
        assert!(require_snapshot(path, "").is_err());
        assert!(rollback(path, &path.join("bad")).is_err());
        Ok(())
    }
}
