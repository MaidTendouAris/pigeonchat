use super::{
    Upgrade, build_info,
    bundle::{self, hash},
    local_asset, new_directory, run,
};
use anyhow::{Context, Result, bail, ensure};
use pigeon_protocol::{
    ServerBuild,
    files::{free_space, regular},
};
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
    let dir = path.parent().context("缺少父目录")?;
    Ok(if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    }
    .canonicalize()?)
}

// Never recurse into links, even in an administrator-provided backup.
fn tree(source: &Path, copy_to: Option<&Path>) -> Result<u64> {
    ensure!(source.symlink_metadata()?.is_dir(), "要求普通目录");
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
                ensure!(fs::copy(&path, to)? == size, "备份文件不完整");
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
        ensure!(regular(&path.join(name))? > 0, "完整备份缺少 {name}");
    }
    ensure!(fingerprint(path)? == expected, "备份 TLS 指纹异常");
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
    ensure!(hash(&path)? == expected, "复制程序后校验失败");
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
        .context("服务端仍在运行，或另一个维护操作尚未结束")?;
    ensure!(
        data.join("maintenance.request").is_file(),
        "请先执行 drain 并等待服务端退出"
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
        "备份位置已存在或无效"
    );
    ensure!(
        !server.starts_with(&data)
            && !server.starts_with(&stage)
            && !dest.starts_with(&data)
            && !dest.starts_with(&stage)
            && !stage.starts_with(&data)
            && !data.starts_with(&stage),
        "程序、数据、暂存和备份路径需隔离"
    );
    ensure!(data.join("community.sqlite3").is_file(), "数据目录无效");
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
        "可用空间不足"
    );
    println!(
        "{} → {} · 协议 v{} · 备份及试启动预留 {} MiB",
        current.release,
        manifest.build.release,
        current.protocol,
        required.div_ceil(1024 * 1024)
    );
    if !apply {
        println!(
            "请分发匹配客户端，暂停自动重启，执行 drain，等所有用户离开且进程退出后再 apply。"
        );
        return Ok(());
    }
    let candidate = prepare_exe(&binary, &server, &manifest.sha256)?;
    ensure!(
        build_info(&candidate)? == manifest.build,
        "程序与签名清单版本不一致"
    );
    let previous_sha256 = hash(&server)?;
    let fingerprint = fingerprint(&data)?;
    new_directory(&backup)?;
    let old = previous_exe(&backup);
    fs::copy(&server, &old)?;
    ensure!(hash(&old)? == previous_sha256, "原程序备份失败");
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
            "试启动 TLS 指纹不符"
        );
    }
    ensure!(
        hash(&server)? == record.previous_sha256
            && hash(&candidate)? == record.next_sha256
            && data.join("maintenance.request").is_file(),
        "维护期间程序或维护标记已变化"
    );
    // Never mark a failed trial as a usable recovery point.
    let mut journal = File::create_new(backup.join("upgrade.json"))?;
    serde_json::to_writer_pretty(&mut journal, &record)?;
    journal.sync_all()?;
    // Only now touch the installed binary. The live database is never opened by the candidate.
    candidate
        .persist(&server)
        .context("替换失败，请保持停服并检查权限")?;
    if hash(&server).ok().as_ref() != Some(&record.next_sha256) {
        prepare_exe(&old, &server, &record.previous_sha256)?
            .persist(&server)
            .context("恢复失败，请使用 rollback")?;
        bail!("替换后验证失败，已恢复旧程序");
    }
    println!(
        "切换完成，备份位于 {}。请执行 resume 并使用原启动参数重启，核对指纹 {}。",
        backup.display(),
        record.fingerprint
    );
    Ok(())
}

pub(super) fn rollback(backup: &Path, out: &Path) -> Result<()> {
    let backup = backup.canonicalize()?;
    ensure!(!parent(out)?.starts_with(&backup), "恢复位置不能位于备份中");
    let record: Record = serde_json::from_slice(&fs::read(backup.join("upgrade.json"))?)?;
    let old = previous_exe(&backup);
    let snapshot = backup.join("data");
    ensure!(
        regular(&old)? > 0 && hash(&old)? == record.previous_sha256,
        "旧程序校验失败"
    );
    require_snapshot(&snapshot, &record.fingerprint)?;
    ensure!(
        snapshot_hashes(&snapshot)? == record.snapshot,
        "备份数据库、配置或证书已变化"
    );
    new_directory(out)?;
    tree(&snapshot, Some(&out.join("data")))?;
    require_snapshot(&out.join("data"), &record.fingerprint)?;
    ensure!(
        snapshot_hashes(&out.join("data"))? == record.snapshot,
        "恢复副本校验失败"
    );
    fs::copy(&old, previous_exe(out))?;
    ensure!(
        hash(&previous_exe(out))? == record.previous_sha256,
        "恢复程序校验失败"
    );
    println!(
        "已导出 {} 和备份数据到 {}。请确认现网已停服，评估备份后新增数据损失，再从新目录启动。",
        record.previous.release,
        out.display()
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
