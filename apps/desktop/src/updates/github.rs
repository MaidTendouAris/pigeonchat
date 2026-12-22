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
        install_test(dir, staged, pkg, expected);
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[tokio::test]
    #[ignore = "run from an older build with trusted stable tag, SHA-256 and GitHub access"]
    async fn live_stable() {
        let tag = std::env::var("PIGEONCHAT_TEST_TAG").unwrap();
        let hash = std::env::var("PIGEONCHAT_TEST_SHA256").unwrap();
        let expected = pigeon_releases::version(&tag).unwrap();
        let latest = pigeon_releases::latest().await.unwrap();
        assert_eq!(latest.tag, tag);
        assert!(latest.is_newer());
        let pkg = latest.package.unwrap();
        assert_eq!(hex::encode(pkg.sha256), hash);
        let dir = tempfile::tempdir().unwrap();
        let bytes = AtomicU64::new(0);
        let staged = pigeon_releases::download(&latest, dir.path(), &bytes)
            .await
            .unwrap();
        assert_eq!(bytes.load(Ordering::Relaxed), pkg.size);
        install_test(dir, staged, pkg, expected);
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn install_test(
        dir: tempfile::TempDir,
        staged: TempPath,
        pkg: Package,
        expected: semver::Version,
    ) {
        let hash = hex::encode(pkg.sha256);
        eprintln!("Verified v{expected} · {} bytes · SHA-256 {hash}", pkg.size);
        let target = dir.path().join("pigeon-desktop.exe");
        if let Some(old) = std::env::var_os("PIGEONCHAT_TEST_OLD_DESKTOP") {
            std::fs::copy(old, &target).unwrap();
        } else {
            std::fs::write(&target, b"test placeholder").unwrap();
        }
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
