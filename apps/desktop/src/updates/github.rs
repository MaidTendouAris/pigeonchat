#[cfg(test)]
mod tests {
    use super::super::*;
    // Only the test binary can request a prerelease. Run the downloaded app
    // solely with --version after checking an independently supplied digest.
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[tokio::test]
    #[ignore = "requires a trusted prerelease tag, SHA-256 and GitHub access"]
    async fn live_prerelease() {
        let tag = std::env::var("PIGEONCHAT_TEST_TAG").unwrap();
        let hash = std::env::var("PIGEONCHAT_TEST_SHA256").unwrap();
        let expected = semver::Version::parse(tag.strip_prefix('v').unwrap()).unwrap();
        assert!(!expected.pre.is_empty());
        let dir = tempfile::tempdir().unwrap();
        let staged = pigeon_releases::verify_prerelease(&tag, &hash, dir.path())
            .await
            .unwrap();
        let pkg = Package {
            size: std::fs::metadata(&staged).unwrap().len(),
            sha256: hex::decode(&hash).unwrap().try_into().unwrap(),
        };
        eprintln!("Verified {tag} · {} bytes · SHA-256 {hash}", pkg.size);
        let target = dir.path().join("pigeon-desktop.exe");
        std::fs::write(&target, b"test placeholder").unwrap();
        let target = super::super::install::Target::open(target).unwrap();
        super::super::install::replace(&target, staged, &pkg, |exe| {
            let out = std::process::Command::new(exe)
                .arg("--version")
                .env("PIGEONCHAT_PROFILE", dir.path().join("isolated"))
                .output()?;
            assert!(out.status.success());
            let text = String::from_utf8(out.stdout).unwrap();
            eprintln!("{text}");
            assert_eq!(
                text.trim(),
                format!(
                    "PigeonChat {expected} (protocol {})",
                    pigeon_protocol::VERSION
                )
            );
            Ok(())
        })
        .unwrap();
    }
}
