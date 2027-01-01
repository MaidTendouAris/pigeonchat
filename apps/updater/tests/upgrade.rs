//! Exercise real processes and temporary data only. Both binaries must be trusted local builds.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

struct Running(Child);

#[test]
fn maintenance_cli_uses_ascii_for_help_and_diagnostics() -> Result<()> {
    let temp = tempfile::tempdir()?;
    for action in [
        "check", "stage", "plan", "apply", "rollback", "keygen", "sign",
    ] {
        let help = Command::new(env!("CARGO_BIN_EXE_pigeon-update"))
            .args([action, "--help"])
            .output()?;
        assert!(help.status.success() && help.stdout.is_ascii() && help.stderr.is_ascii());
    }
    let missing = Command::new(env!("CARGO_BIN_EXE_pigeon-update"))
        .current_dir(temp.path())
        .args(["check", "--server", "不存在"])
        .output()?;
    assert!(!missing.status.success() && missing.stderr.is_ascii());
    assert!(String::from_utf8(missing.stderr)?.contains("Could not locate server binary"));
    Ok(())
}
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(mut predicate: impl FnMut() -> bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !predicate() {
        ensure!(Instant::now() < deadline, "server timed out");
        sleep(Duration::from_millis(80));
    }
    Ok(())
}

fn run(command: &mut Command, success: bool) -> Result<String> {
    let output = command.output()?;
    ensure!(
        output.status.success() == success,
        "{command:?} {:?} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn start(binary: &Path, root: &Path) -> Result<Running> {
    let mut child = Running(
        Command::new(binary)
            .current_dir(root)
            .args(["--bind", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let stdout = child.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader};
        for line in BufReader::new(stdout)
            .lines()
            .map_while(std::io::Result::ok)
        {
            if line.starts_with("TLS SHA-256") {
                let _ = tx.send(());
            }
        }
    });
    rx.recv_timeout(Duration::from_secs(15))?;
    Ok(child)
}

#[test]
#[ignore = "requires trusted earlier and current same-protocol pigeon-server builds"]
fn offline_upgrade_and_export() -> Result<()> {
    let old = PathBuf::from(std::env::var_os("PIGEONCHAT_TEST_OLD_SERVER").context("old build")?)
        .canonicalize()?;
    let new = PathBuf::from(std::env::var_os("PIGEONCHAT_TEST_NEW_SERVER").context("new build")?)
        .canonicalize()?;
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = format!("pigeon-server{}", std::env::consts::EXE_SUFFIX);
    let server = root.join(&name);
    fs::copy(&old, &server)?;
    let update = |arg: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pigeon-update"));
        cmd.current_dir(root).arg(arg);
        cmd
    };
    let mut process = start(&server, root)?;
    let public = run(update("keygen").args(["--key", "private"]), true)?;
    run(
        update("sign")
            .arg("--server")
            .arg(&new)
            .args(["--key", "private", "--out", "stage"]),
        true,
    )?;
    let args = [
        "--version",
        env!("CARGO_PKG_VERSION"),
        "--public-key",
        &public,
        "--server",
        &name,
        "--data",
        "data",
        "--stage",
        "stage",
        "--backup",
        "save",
    ];
    run(update("plan").args(args), true)?;
    run(update("apply").args(args), false)?;
    assert!(!root.join("save").exists());
    run(Command::new(&server).current_dir(root).arg("drain"), true)?;
    wait_until(|| process.0.try_wait().unwrap().is_some())?;
    let tls = fs::read(root.join("data/tls.json"))?;
    let asset = root
        .join("stage")
        .join(pigeon_protocol::ServerTarget::local().asset().unwrap());
    fs::write(&asset, b"bad")?;
    run(update("apply").args(args), false)?;
    assert!(!root.join("save").exists());
    assert!(fs::read(&server)? == fs::read(&old)?);
    fs::copy(&new, &asset)?;
    // A valid signed candidate must still be able to open a copy of this community.
    let mut broken: serde_json::Value = serde_json::from_slice(&tls)?;
    broken["private_key"] = serde_json::json!([]);
    fs::write(root.join("data/tls.json"), serde_json::to_vec(&broken)?)?;
    let mut invalid = args;
    *invalid.last_mut().unwrap() = "failed-trial";
    run(update("apply").args(invalid), false)?;
    assert!(root.join("failed-trial/data/backup.complete").is_file());
    assert!(!root.join("failed-trial/upgrade.json").exists());
    assert!(fs::read(&server)? == fs::read(&old)?);
    fs::write(root.join("data/tls.json"), &tls)?;
    run(update("apply").args(args), true)?;
    assert!(root.join("save/data/backup.complete").is_file());
    assert!(fs::read(&server)? == fs::read(new)?);
    run(Command::new(&server).current_dir(root).arg("resume"), true)?;
    let mut process = start(&server, root)?;
    run(Command::new(&server).current_dir(root).arg("drain"), true)?;
    wait_until(|| process.0.try_wait().unwrap().is_some())?;
    assert!(process.0.wait()?.success());
    let restore = ["--backup", "save", "--out", "recovered"];
    run(update("rollback").args(restore), true)?;
    run(update("rollback").args(restore), false)?;
    fs::write(root.join("save/data/community.sqlite3"), b"corrupt")?;
    run(
        update("rollback").args(["--backup", "save", "--out", "damaged"]),
        false,
    )?;
    assert!(!root.join("damaged").exists());
    let recovered = root.join("recovered");
    assert!(fs::read(recovered.join(&name))? == fs::read(old)?);
    for dir in [root, recovered.as_path()] {
        assert!(fs::read(dir.join("data/tls.json"))? == tls);
    }
    run(
        Command::new(recovered.join(name))
            .current_dir(recovered)
            .arg("check-backup"),
        true,
    )?;
    Ok(())
}
