use std::{fs, path::Path, process::Command};

fn server(root: &Path, args: &[&str], success: bool) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_pigeon-server"))
        .current_dir(root)
        .args(["--data", "社区"])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{args:?}");
    assert!(
        output.stdout.is_ascii() && output.stderr.is_ascii(),
        "{args:?}"
    );
    String::from_utf8(if success {
        output.stdout
    } else {
        output.stderr
    })
    .unwrap()
}

#[test]
fn console_is_ascii_without_changing_paths_or_machine_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    assert!(server(root, &["--help"], true).contains("Self-hosted PigeonChat server"));
    let build = server(root, &["build-info"], true);
    let info: pigeon_protocol::ServerBuild = serde_json::from_str(&build).unwrap();
    assert_eq!(info, pigeon_protocol::ServerBuild::local());
    assert!(server(root, &["owner-token"], true).starts_with("One-time owner token "));
    assert!(server(root, &["backup", "备份.sqlite3"], true).starts_with("Backup written to "));
    assert!(root.join("备份.sqlite3").is_file());
    assert!(root.join("社区/community.sqlite3").is_file());
    assert!(server(root, &["backup", "备份.sqlite3"], false).contains("OS error"));
}

#[test]
fn validation_and_system_errors_are_readable_in_an_ascii_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    assert!(server(root, &["set-max-sessions", "错误"], false).contains("invalid value"));
    assert!(server(root, &["set-max-sessions", "0"], false).contains("Session limit"));
    assert!(server(root, &["resume"], false).contains("maintenance.request"));
    fs::create_dir(root.join("社区")).unwrap();
    fs::write(root.join("社区/server.json"), r#"{"未知设置":true}"#).unwrap();
    assert!(server(root, &["owner-token"], false).contains("Could not parse server.json"));
}
