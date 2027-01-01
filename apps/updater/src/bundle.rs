use super::{Trust, build_info, console::regular, free_space, local_asset, new_directory};
use anyhow::{Result, anyhow, ensure};
use pigeon_protocol::{ServerBuild, ServerTarget, files::hasher};
use pigeon_releases::Release;
use ring::{
    rand::SystemRandom,
    signature::{self, Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub build: ServerBuild,
    pub bytes: u64,
    pub sha256: String,
    signature: String,
}

impl Manifest {
    fn message(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "MaidTendouAris/pigeonchat/server/v1",
            &self.build,
            self.bytes,
            &self.sha256,
        ))?)
    }

    pub fn verify_file(&self, path: &Path) -> Result<()> {
        ensure!(
            regular(path)? == self.bytes && hash(path)? == self.sha256,
            "Server binary size or SHA-256 mismatch"
        );
        Ok(())
    }
}

pub(super) fn hash(path: &Path) -> Result<String> {
    let mut digest = hasher();
    let mut file = File::open(path)?;
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    Ok(hex::encode(digest.finish()))
}

fn keypair(pkcs8: &[u8]) -> Result<Ed25519KeyPair> {
    Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| anyhow!("Invalid signing key"))
}
pub(super) fn keygen(path: &Path) -> Result<()> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| anyhow!("Could not generate the signing key"))?;
    let public = hex::encode(keypair(pkcs8.as_ref())?.public_key());
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.write(true).create_new(true).open(path)?;
    file.write_all(pkcs8.as_ref())?;
    file.sync_all()?;
    println!("{public}");
    Ok(())
}

pub(super) fn sign(
    server: &Path,
    key: &Path,
    out: &Path,
    actions_sha256: Option<&str>,
) -> Result<()> {
    let local = ServerBuild::local();
    let build = if actions_sha256.is_some() {
        // The native runner checked build-info. Never execute a downloaded artifact on the signing host.
        let name = server.file_name().and_then(|s| s.to_str());
        let target = [ServerTarget::WindowsX64, ServerTarget::LinuxX64]
            .into_iter()
            .find(|t| t.asset() == name)
            .ok_or_else(|| anyhow!("Unrecognized GitHub Actions server asset name"))?;
        ServerBuild { target, ..local }
    } else {
        let actual = build_info(server)?;
        ensure!(
            actual == local,
            "Use the maintenance tool from the same release to sign this build"
        );
        actual
    };
    ensure!(
        pigeon_releases::version(&build.release).is_some(),
        "Only stable releases are supported"
    );
    let name = build
        .target
        .asset()
        .ok_or_else(|| anyhow!("Unsupported platform"))?;
    let pair = keypair(&fs::read(key)?)?;
    new_directory(out)?;
    let file = out.join(name);
    let bytes = fs::copy(server, &file)?;
    ensure!(
        (1..=128 * 1024 * 1024).contains(&bytes),
        "Invalid server binary size"
    );
    let mut manifest = Manifest {
        build,
        bytes,
        sha256: hash(&file)?,
        signature: String::new(),
    };
    ensure!(
        actions_sha256.is_none_or(|digest| digest == manifest.sha256),
        "SHA-256 does not match the GitHub Actions build"
    );
    manifest.signature = hex::encode(pair.sign(&manifest.message()?).as_ref());
    fs::write(
        out.join(format!("{name}.update.json")),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    println!(
        "Release files created. Public key {}",
        hex::encode(pair.public_key())
    );
    Ok(())
}

fn newer(trust: &Trust, current: &ServerBuild) -> Result<()> {
    let target = Release {
        tag: format!("v{}", trust.version),
        package: None,
    };
    ensure!(
        target.is_newer_than(&current.release),
        "Select a stable release newer than the installed version"
    );
    ensure!(
        hex::decode(&trust.public_key)?.len() == 32,
        "Invalid public key length"
    );
    Ok(())
}

pub(super) fn verify(
    trust: &Trust,
    current: &ServerBuild,
    exe: &Path,
    metadata: &Path,
) -> Result<Manifest> {
    newer(trust, current)?;
    ensure!(regular(metadata)? <= 8192, "Manifest exceeds 8192 bytes");
    let manifest: Manifest = serde_json::from_slice(&fs::read(metadata)?)?;
    signature::UnparsedPublicKey::new(&signature::ED25519, hex::decode(&trust.public_key)?)
        .verify(&manifest.message()?, &hex::decode(&manifest.signature)?)
        .map_err(|_| anyhow!("Invalid release signature"))?;
    ensure!(
        manifest.build.release == trust.version && manifest.build.target == current.target,
        "Target version or platform mismatch"
    );
    ensure!(
        manifest.build.protocol == current.protocol,
        "Use the manual upgrade procedure to change protocol versions"
    );
    ensure!(
        (1..=128 * 1024 * 1024).contains(&manifest.bytes),
        "Invalid file size"
    );
    manifest.verify_file(exe)?;
    Ok(manifest)
}

pub(super) async fn stage(trust: &Trust, current: &ServerBuild, out: &Path) -> Result<()> {
    newer(trust, current)?;
    let name = local_asset()?;
    let latest = pigeon_releases::latest_server(current.target)
        .await
        .map_err(super::release_error)?;
    ensure!(
        latest.tag.trim_start_matches('v') == trust.version,
        "The requested version is not the latest stable release. Check again."
    );
    new_directory(out)?;
    ensure!(
        free_space(out)? > latest.package.as_ref().unwrap().size + 8192,
        "Insufficient disk space for staging"
    );
    let (exe, metadata) = pigeon_releases::download_server(&latest, current.target, out)
        .await
        .map_err(super::release_error)?;
    verify(trust, current, &exe, &metadata)?;
    exe.persist_noclobber(out.join(name))?;
    metadata.persist_noclobber(out.join(format!("{name}.update.json")))?;
    println!("Verified and staged {}", latest.tag);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actions_signing_requires_the_named_artifact_and_its_digest() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let key = dir.path().join("key");
        keygen(&key)?;
        let trust = Trust {
            version: ServerBuild::local().release,
            public_key: hex::encode(keypair(&fs::read(&key)?)?.public_key()),
        };
        let invalid = dir.path().join("bad");
        assert!(sign(&key, &key, &invalid, Some(&hash(&key)?)).is_err());
        for target in [ServerTarget::WindowsX64, ServerTarget::LinuxX64] {
            let name = target.asset().unwrap();
            let exe = dir.path().join(name);
            fs::write(&exe, b"server")?;
            let out = dir.path().join(format!("{name}.dist"));
            let bad = dir.path().join(format!("{name}.bad"));
            assert!(sign(&exe, &key, &bad, Some(&"00".repeat(32))).is_err());
            assert!(!bad.join(format!("{name}.update.json")).exists());
            sign(&exe, &key, &out, Some(&hash(&exe)?))?;
            let old = ServerBuild {
                release: "0.0.0".into(),
                target,
                ..ServerBuild::local()
            };
            verify(
                &trust,
                &old,
                &out.join(name),
                &out.join(format!("{name}.update.json")),
            )?;
        }
        Ok(())
    }

    #[test]
    fn signed_install_is_pinned_to_key_release_protocol_platform_and_content() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("exe");
        fs::write(&exe, b"server")?;
        let key = dir.path().join("key");
        keygen(&key)?;
        assert!(keygen(&key).is_err());
        let pair = keypair(&fs::read(&key)?)?;
        let mut trust = Trust {
            version: "999.0.0".into(),
            public_key: hex::encode(pair.public_key()),
        };
        let current = ServerBuild::local();
        let mut manifest = Manifest {
            build: ServerBuild {
                release: trust.version.clone(),
                ..current.clone()
            },
            bytes: 6,
            sha256: hash(&exe)?,
            signature: String::new(),
        };
        let metadata = dir.path().join("manifest");
        let write_signed = |m: &mut Manifest| -> Result<()> {
            m.signature = hex::encode(pair.sign(&m.message()?).as_ref());
            fs::write(&metadata, serde_json::to_vec(m)?)?;
            Ok(())
        };
        write_signed(&mut manifest)?;
        verify(&trust, &current, &exe, &metadata)?;
        assert!(verify(&trust, &manifest.build, &exe, &metadata).is_err());
        trust.version = "999.1.0".into();
        assert!(verify(&trust, &current, &exe, &metadata).is_err());
        trust.version = manifest.build.release.clone();
        fs::write(&exe, b"tamper")?;
        assert!(verify(&trust, &current, &exe, &metadata).is_err());
        fs::write(&exe, b"server")?;
        manifest.build.protocol += 1;
        write_signed(&mut manifest)?;
        assert!(verify(&trust, &current, &exe, &metadata).is_err());
        manifest.build.protocol -= 1;
        manifest.build.target = pigeon_protocol::ServerTarget::Other;
        write_signed(&mut manifest)?;
        assert!(verify(&trust, &current, &exe, &metadata).is_err());
        manifest.build.target = current.target;
        write_signed(&mut manifest)?;
        trust.public_key = "00".repeat(32);
        assert!(verify(&trust, &current, &exe, &metadata).is_err());
        Ok(())
    }
}
