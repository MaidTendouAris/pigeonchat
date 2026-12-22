use super::{Trust, build_info, local_asset, new_directory};
use anyhow::{Result, anyhow, ensure};
use pigeon_protocol::{
    ServerBuild, ServerTarget,
    files::{free_space, hasher, regular},
};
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
            "服务端长度或 SHA-256 不符"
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
    Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| anyhow!("签名密钥无效"))
}
pub(super) fn keygen(path: &Path) -> Result<()> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| anyhow!("无法创建签名密钥"))?;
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
            .ok_or_else(|| anyhow!("无法识别 Actions 服务端资产名"))?;
        ServerBuild { target, ..local }
    } else {
        let actual = build_info(server)?;
        ensure!(actual == local, "请使用同版本的维护工具签名正式构建");
        actual
    };
    ensure!(
        pigeon_releases::version(&build.release).is_some(),
        "仅支持正式版"
    );
    let name = build
        .target
        .asset()
        .ok_or_else(|| anyhow!("不支持的平台"))?;
    let pair = keypair(&fs::read(key)?)?;
    new_directory(out)?;
    let file = out.join(name);
    let bytes = fs::copy(server, &file)?;
    ensure!(
        (1..=128 * 1024 * 1024).contains(&bytes),
        "服务端文件大小异常"
    );
    let mut manifest = Manifest {
        build,
        bytes,
        sha256: hash(&file)?,
        signature: String::new(),
    };
    ensure!(
        actions_sha256.is_none_or(|digest| digest == manifest.sha256),
        "与 Actions 构建摘要不符"
    );
    manifest.signature = hex::encode(pair.sign(&manifest.message()?).as_ref());
    fs::write(
        out.join(format!("{name}.update.json")),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    println!("发布文件已生成，公钥 {}", hex::encode(pair.public_key()));
    Ok(())
}

fn newer(trust: &Trust, current: &ServerBuild) -> Result<()> {
    let target = Release {
        tag: format!("v{}", trust.version),
        package: None,
    };
    ensure!(
        target.is_newer_than(&current.release),
        "必须指定比当前版本高的正式版"
    );
    ensure!(hex::decode(&trust.public_key)?.len() == 32, "公钥长度不符");
    Ok(())
}

pub(super) fn verify(
    trust: &Trust,
    current: &ServerBuild,
    exe: &Path,
    metadata: &Path,
) -> Result<Manifest> {
    newer(trust, current)?;
    ensure!(regular(metadata)? <= 8192, "清单过大");
    let manifest: Manifest = serde_json::from_slice(&fs::read(metadata)?)?;
    signature::UnparsedPublicKey::new(&signature::ED25519, hex::decode(&trust.public_key)?)
        .verify(&manifest.message()?, &hex::decode(&manifest.signature)?)
        .map_err(|_| anyhow!("发布签名无效"))?;
    ensure!(
        manifest.build.release == trust.version && manifest.build.target == current.target,
        "目标版本或平台不符"
    );
    ensure!(
        manifest.build.protocol == current.protocol,
        "跨协议升级请使用手动维护流程"
    );
    ensure!(
        (1..=128 * 1024 * 1024).contains(&manifest.bytes),
        "文件大小异常"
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
        "指定版本不是最新正式版，请重新检查"
    );
    new_directory(out)?;
    ensure!(
        free_space(out)? > latest.package.as_ref().unwrap().size + 8192,
        "暂存空间不足"
    );
    let (exe, metadata) = pigeon_releases::download_server(&latest, current.target, out)
        .await
        .map_err(super::release_error)?;
    verify(trust, current, &exe, &metadata)?;
    exe.persist_noclobber(out.join(name))?;
    metadata.persist_noclobber(out.join(format!("{name}.update.json")))?;
    println!("已验证并暂存 {}", latest.tag);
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
