use super::{Package, Problem};
use ring::digest::{Context, SHA256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempPath;

pub(super) const SUPPORTED: bool = cfg!(all(windows, target_arch = "x86_64"));

// Keep the identity of the image we actually started. A second instance
// may have already updated the application while this one was still running.
pub(super) struct Target {
    path: PathBuf,
    image: same_file::Handle,
}

impl Target {
    pub(super) fn current() -> Option<Self> {
        if !SUPPORTED {
            return None;
        }
        Self::open(std::env::current_exe().ok()?)
    }

    pub(super) fn open(path: PathBuf) -> Option<Self> {
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let image = same_file::Handle::from_path(&path).ok()?;
        Some(Self { path, image })
    }

    pub(super) fn directory(&self) -> &Path {
        self.path.parent().expect("the executable has a parent")
    }

    pub(super) fn restart(&self, staged: TempPath, package: Package) -> Result<(), Problem> {
        replace(self, staged, &package, |path| {
            Command::new(path)
                .args(["--wait-for-update-parent", &std::process::id().to_string()])
                .spawn()
                .map(|_| ())
        })
    }
}

// Reopen at the final path. On Windows prevent writes and renames until the
// verified process has started, including while virus scanners inspect the file.
fn verified(path: &Path, package: &Package) -> Result<fs::File, Problem> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let mut file = options.open(path).map_err(|_| Problem::Disk)?;
    let metadata = path.symlink_metadata().map_err(|_| Problem::Disk)?;
    if !metadata.is_file() || metadata.len() != package.size {
        return Err(Problem::Integrity);
    }
    let mut hash = Context::new(&SHA256);
    let mut buf = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|_| Problem::Disk)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    if hash.finish().as_ref() != package.sha256 {
        return Err(Problem::Integrity);
    }
    Ok(file)
}

// A running Windows image can be renamed on ordinary writable NTFS volumes,
// but cannot be overwritten. Both moves stay on the same volume. Keep the
// previous executable even on success for manual recovery after a bad release.
pub(super) fn replace(
    target: &Target,
    staged: TempPath,
    package: &Package,
    launch: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), Problem> {
    let exe = &target.path;
    let backup = exe.with_file_name(format!(
        "pigeon-desktop-previous-{}.bak",
        uuid::Uuid::new_v4()
    ));
    if staged.parent() != exe.parent() {
        return Err(Problem::Disk);
    }
    drop(verified(&staged, package)?);
    let lock = fs::File::open(exe).map_err(|_| Problem::Disk)?;
    lock.try_lock().map_err(|_| Problem::Disk)?;
    let locked = same_file::Handle::from_file(lock).map_err(|_| Problem::Disk)?;
    if locked != target.image {
        return Err(Problem::Changed);
    }
    fs::rename(exe, &backup).map_err(|_| Problem::Disk)?;
    let commit = staged.persist_noclobber(exe).map_err(|_| Problem::Disk);
    let installed = commit.is_ok();
    let result = commit.and_then(|_| {
        let _guard = verified(exe, package)?;
        launch(exe).map_err(|_| Problem::Launch)
    });
    if result.is_err() {
        // Don't overwrite an unexpected occupant if another process won the race.
        if (!installed && exe.try_exists().unwrap_or(true)) || fs::rename(&backup, exe).is_err() {
            return Err(Problem::Restore);
        }
    }
    result
}

#[cfg(windows)]
pub(crate) fn wait_for_parent() {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--wait-for-update-parent")) {
        return;
    }
    if let Some(pid) = args
        .next()
        .and_then(|arg| arg.to_str()?.parse::<u32>().ok())
    {
        // SAFETY: the handle has only wait access and is closed exactly once.
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                let _ = WaitForSingleObject(handle, 15_000);
                let _ = CloseHandle(handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(data: &[u8]) -> Package {
        Package {
            size: data.len() as u64,
            sha256: ring::digest::digest(&SHA256, data)
                .as_ref()
                .try_into()
                .unwrap(),
        }
    }

    #[test]
    fn tamper_and_launch_failure_leave_the_original_intact() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("test.exe");
        fs::write(&exe, b"original").unwrap();
        let target = Target::open(exe.clone()).unwrap();
        for (bytes, expected) in [(b"bad", Problem::Integrity), (b"new", Problem::Launch)] {
            let stage = tempfile::NamedTempFile::new_in(&dir)
                .unwrap()
                .into_temp_path();
            fs::write(&stage, bytes).unwrap();
            let result = replace(&target, stage, &package(b"new"), |path| {
                assert_eq!(fs::read(path)?, b"new");
                Err(std::io::Error::other("simulated launch failure"))
            });
            assert_eq!(result, Err(expected));
            assert_eq!(fs::read(&exe).unwrap(), b"original");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn stale_instance_cannot_overwrite_another_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("test.exe");
        fs::write(&exe, b"original").unwrap();
        let target = Target::open(exe.clone()).unwrap();
        fs::rename(&exe, dir.path().join("backup")).unwrap();
        fs::write(&exe, b"newer").unwrap();
        let stage = tempfile::NamedTempFile::new_in(&dir)
            .unwrap()
            .into_temp_path();
        fs::write(&stage, b"new").unwrap();
        assert_eq!(
            replace(&target, stage, &package(b"new"), |_| panic!()),
            Err(Problem::Changed)
        );
        assert_eq!(fs::read(exe).unwrap(), b"newer");
    }

    #[cfg(windows)]
    #[test]
    fn running_windows_image_can_be_replaced_and_relaunched() {
        use std::process::Stdio;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("测试 desktop.exe");
        let server = dir.path().join("pigeon-server.exe");
        fs::write(&server, b"leave alone").unwrap();
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let staged = tempfile::NamedTempFile::new_in(&dir)
            .unwrap()
            .into_temp_path();
        fs::copy(&exe, &staged).unwrap();
        let pkg = package(&fs::read(&staged).unwrap());
        // Run only a copy of this test harness in a private directory.
        let mut running = Command::new(&exe)
            .env("PIGEONCHAT_TEST_HOLD_EXE", "1")
            .args([
                "--ignored",
                "--exact",
                "updates::install::tests::wait_on_stdin",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let target = Target::open(exe.clone()).unwrap();
        let result = replace(&target, staged, &pkg, |path| {
            let output = Command::new(path).arg("--list").output()?;
            assert!(output.status.success());
            assert!(running.try_wait()?.is_none());
            Ok(())
        });
        drop(running.stdin.take());
        assert!(running.wait().unwrap().success());
        result.unwrap();
        assert!(exe.exists());
        assert!(fs::read_dir(dir.path()).unwrap().any(|e| {
            e.unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "bak")
        }));
        assert_eq!(fs::read(server).unwrap(), b"leave alone");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "subprocess of running_windows_image_can_be_replaced_and_relaunched"]
    fn wait_on_stdin() {
        if std::env::var_os("PIGEONCHAT_TEST_HOLD_EXE").is_some() {
            let _ = std::io::stdin().read(&mut [0]);
        }
    }
}
