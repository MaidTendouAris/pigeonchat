//! Release discovery and bounded downloads shared by the desktop and server updater.
//! Never follow a URL supplied in release text, the local cache or a chat message.
use pigeon_protocol::ServerTarget;
const VERSION: &str = env!("CARGO_PKG_VERSION");
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Problem {
    Network,
    Limited,
    Unavailable,
    Invalid,
    Changed,
    Integrity,
    Disk,
    Launch,
    Restore,
    MissingServer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub size: u64,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub tag: String,
    pub package: Option<Package>,
}

impl Release {
    pub fn is_newer(&self) -> bool {
        self.is_newer_than(VERSION)
    }

    pub fn is_newer_than(&self, current: &str) -> bool {
        version(&self.tag)
            .zip(Version::parse(current).ok())
            .is_some_and(|(remote, local)| remote.cmp_precedence(&local).is_gt())
    }
}

use reqwest::{Client, StatusCode, redirect};
use ring::digest::{Context, SHA256};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tempfile::TempPath;
use tokio::io::AsyncWriteExt;

const REPO: &str = "MaidTendouAris/pigeonchat";
const MAX_METADATA: usize = 1024 * 1024;
const MAX_BINARY: u64 = 128 * 1024 * 1024;

pub fn release_page(release: Option<&Release>) -> String {
    let base = format!("https://github.com/{REPO}/releases");
    match release {
        Some(r) if version(&r.tag).is_some() => format!("{base}/tag/{}", r.tag),
        _ => base,
    }
}

fn asset_name() -> String {
    format!(
        "pigeon-desktop-windows-x64-p{}.exe",
        pigeon_protocol::VERSION
    )
}

pub fn version(tag: &str) -> Option<Version> {
    if tag.len() > 80 {
        return None;
    }
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    version.pre.is_empty().then_some(version)
}

fn allowed_redirect(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
}

fn client(assets: bool) -> Result<Client, Problem> {
    Client::builder()
        .user_agent(format!("PigeonChat/{VERSION}"))
        .https_only(true)
        .connect_timeout(Duration::from_secs(8))
        .read_timeout(Duration::from_secs(25))
        .redirect(redirect::Policy::custom(move |attempt| {
            if assets && attempt.previous().len() <= 3 && allowed_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| Problem::Network)
}

#[derive(Clone, Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Clone, Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

fn parse_release(data: &[u8]) -> Result<Release, Problem> {
    Ok(describe(stable(data)?))
}

fn stable(data: &[u8]) -> Result<GithubRelease, Problem> {
    let raw: GithubRelease = serde_json::from_slice(data).map_err(|_| Problem::Invalid)?;
    if raw.draft || raw.prerelease || version(&raw.tag_name).is_none() {
        return Err(Problem::Invalid);
    }
    Ok(raw)
}

fn describe(raw: GithubRelease) -> Release {
    describe_asset(raw, &asset_name())
}

fn describe_asset(raw: GithubRelease, name: &str) -> Release {
    let mut candidates = raw.assets.into_iter().filter(|asset| asset.name == name);
    let package = candidates.next().and_then(|asset| {
        if candidates.next().is_some()
            || asset.state != "uploaded"
            || !(1..=MAX_BINARY).contains(&asset.size)
        {
            return None;
        }
        let digest = asset.digest?;
        let mut sha256 = [0; 32];
        hex::decode_to_slice(digest.strip_prefix("sha256:")?, &mut sha256).ok()?;
        Some(Package {
            size: asset.size,
            sha256,
        })
    });
    Release {
        tag: raw.tag_name,
        package,
    }
}

fn check_status(status: StatusCode) -> Result<(), Problem> {
    match status {
        StatusCode::OK => Ok(()),
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => Err(Problem::Limited),
        StatusCode::NOT_FOUND => Err(Problem::Unavailable),
        _ => Err(Problem::Network),
    }
}

async fn metadata(endpoint: &str) -> Result<Vec<u8>, Problem> {
    let mut response = client(false)?
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/{endpoint}"
        ))
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| Problem::Network)?;
    check_status(response.status())?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Problem::Network)? {
        if data.len() + chunk.len() > MAX_METADATA {
            return Err(Problem::Invalid);
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

pub async fn latest() -> Result<Release, Problem> {
    parse_release(&metadata("latest").await?)
}

pub async fn download(
    expected: &Release,
    dir: &Path,
    bytes: &AtomicU64,
) -> Result<TempPath, Problem> {
    // A cached tag or checksum is never sufficient authority to install anything.
    let release = latest().await?;
    if release != *expected || !release.is_newer() {
        return Err(Problem::Changed);
    }
    fetch_asset(&release, dir, bytes).await
}

async fn fetch_asset(
    release: &Release,
    dir: &Path,
    bytes: &AtomicU64,
) -> Result<TempPath, Problem> {
    fetch_named(release, &asset_name(), dir, bytes).await
}

async fn fetch_named(
    release: &Release,
    name: &str,
    dir: &Path,
    bytes: &AtomicU64,
) -> Result<TempPath, Problem> {
    let package = release.package.ok_or(Problem::Changed)?;
    let response = client(true)?
        .get(format!(
            "https://github.com/{REPO}/releases/download/{}/{}",
            release.tag, name
        ))
        .timeout(Duration::from_secs(15 * 60))
        .send()
        .await
        .map_err(|_| Problem::Network)?;
    stage(response, package, dir, bytes).await
}

async fn stage(
    mut response: reqwest::Response,
    package: Package,
    dir: &Path,
    bytes: &AtomicU64,
) -> Result<TempPath, Problem> {
    if response.status() != StatusCode::OK {
        return Err(Problem::Network);
    }
    if response
        .content_length()
        .is_some_and(|length| length != package.size)
    {
        return Err(Problem::Integrity);
    }
    let (file, path) = tempfile::Builder::new()
        .prefix(".pigeon-update-")
        .tempfile_in(dir)
        .map_err(|_| Problem::Disk)?
        .into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut digest = Context::new(&SHA256);
    let mut received = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| Problem::Network)? {
        received += chunk.len() as u64;
        if received > package.size {
            return Err(Problem::Integrity);
        }
        file.write_all(&chunk).await.map_err(|_| Problem::Disk)?;
        digest.update(&chunk);
        bytes.store(received, Ordering::Relaxed);
    }
    if received != package.size || digest.finish().as_ref() != package.sha256 {
        return Err(Problem::Integrity);
    }
    file.flush().await.map_err(|_| Problem::Disk)?;
    file.sync_all().await.map_err(|_| Problem::Disk)?;
    Ok(path)
}

/// A desktop-only release must never be advertised as a server update.
fn server_release(raw: GithubRelease, target: ServerTarget) -> Result<(Release, Release), Problem> {
    let name = target.asset().ok_or(Problem::MissingServer)?;
    let manifest = describe_asset(raw.clone(), &format!("{name}.update.json"));
    if !manifest.package.is_some_and(|p| p.size <= 8192) {
        return Err(Problem::MissingServer);
    }
    let release = describe_asset(raw, name);
    release.package.ok_or(Problem::MissingServer)?;
    Ok((release, manifest))
}

pub async fn latest_server(target: ServerTarget) -> Result<Release, Problem> {
    server_release(stable(&metadata("latest").await?)?, target).map(|(release, _)| release)
}

/// Pin the reviewed tag. Never change the requested version between check and stage.
pub async fn download_server(
    expected: &Release,
    target: ServerTarget,
    dir: &Path,
) -> Result<(TempPath, TempPath), Problem> {
    let (release, manifest) = server_release(stable(&metadata("latest").await?)?, target)?;
    if release != *expected {
        return Err(Problem::Changed);
    }
    let name = target.asset().ok_or(Problem::MissingServer)?;
    let bytes = AtomicU64::new(0);
    let signed = fetch_named(&manifest, &format!("{name}.update.json"), dir, &bytes).await?;
    Ok((fetch_named(&release, name, dir, &bytes).await?, signed))
}

#[cfg(feature = "test-support")]
pub async fn verify_prerelease(tag: &str, hash: &str, dir: &Path) -> Result<TempPath, Problem> {
    let expected = Version::parse(tag.strip_prefix('v').ok_or(Problem::Invalid)?)
        .map_err(|_| Problem::Invalid)?;
    if expected.pre.is_empty() {
        return Err(Problem::Invalid);
    }
    let data = metadata(&format!("tags/{tag}")).await?;
    assert_eq!(parse_release(&data), Err(Problem::Invalid));
    let raw: GithubRelease = serde_json::from_slice(&data).map_err(|_| Problem::Invalid)?;
    if !raw.prerelease || raw.draft || raw.tag_name != tag {
        return Err(Problem::Invalid);
    }
    let release = describe(raw);
    let pkg = release.package.ok_or(Problem::Invalid)?;
    if hex::encode(pkg.sha256) != hash.to_ascii_lowercase() {
        return Err(Problem::Integrity);
    }
    fetch_asset(&release, dir, &AtomicU64::new(0)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn server_assets_are_platform_specific_and_dedicated() {
        let data = json!({"tag_name":"v999.1.0","draft":false,"prerelease":false,"assets":[
            {"name":"pigeon-server-linux-x64","size":42,"state":"uploaded","digest":format!("sha256:{}", "ab".repeat(32))},
            {"name":"pigeon-server-linux-x64.update.json","size":400,"state":"uploaded","digest":format!("sha256:{}", "cd".repeat(32))}
        ]});
        let raw = || stable(data.to_string().as_bytes()).unwrap();
        assert!(
            server_release(raw(), ServerTarget::LinuxX64)
                .unwrap()
                .0
                .is_newer()
        );
        let mut incomplete = raw();
        incomplete.assets.pop();
        assert_eq!(
            server_release(incomplete, ServerTarget::LinuxX64),
            Err(Problem::MissingServer)
        );
        assert_eq!(
            server_release(raw(), ServerTarget::WindowsX64),
            Err(Problem::MissingServer)
        );
        assert!(describe(raw()).package.is_none());
    }

    #[test]
    fn only_full_releases_and_exact_compatible_assets() {
        let asset = json!({
            "name": asset_name(), "state": "uploaded", "size": 3000,
            "digest": format!("sha256:{}", "ab".repeat(32)),
            "browser_download_url": "https://example.org/not-used"
        });
        let mut data = json!({
            "tag_name": "v1.10.0", "draft": false, "prerelease": false,
            "assets": [asset]
        });
        let parse = |value: &serde_json::Value| parse_release(value.to_string().as_bytes());
        let release = parse(&data).unwrap();
        assert_eq!(release.package.unwrap().sha256, [0xab; 32]);
        assert_eq!(
            release_page(Some(&release)),
            format!("https://github.com/{REPO}/releases/tag/v1.10.0")
        );
        for key in ["draft", "prerelease"] {
            data[key] = json!(true);
            assert_eq!(parse(&data), Err(Problem::Invalid));
            data[key] = json!(false);
        }
        for (key, value) in [
            ("digest", json!(null)),
            ("digest", json!("sha256:00")),
            ("digest", json!("sha1:abcd")),
            ("size", json!(MAX_BINARY + 1)),
            ("size", json!(0)),
            ("state", json!("new")),
            ("name", json!("pigeon-server.exe")),
            ("name", json!("pigeon-desktop-windows-x64-p999.exe")),
            ("name", json!("PigeonChat-Windows-x64.zip")),
        ] {
            let mut candidate = data.clone();
            candidate["assets"][0][key] = value;
            assert!(parse(&candidate).unwrap().package.is_none(), "{key}");
        }
        data["assets"] = json!([asset, asset]);
        assert!(parse(&data).unwrap().package.is_none());
        data["assets"] = json!([]);
        assert!(parse(&data).unwrap().package.is_none());
        assert_eq!(parse_release(b"not json"), Err(Problem::Invalid));
    }

    #[test]
    fn semver_and_download_origins_are_strict() {
        assert!(version("v1.10.0").unwrap() > version("1.9.0").unwrap());
        for invalid in [
            "v1",
            "v1.2.3-rc.1",
            "x/y",
            "v1.0.0?redirect",
            "1.2.3#bad",
            "01.2.3",
        ] {
            assert!(version(invalid).is_none());
        }
        for url in [
            "http://release-assets.githubusercontent.com/file",
            "https://release-assets.githubusercontent.com.example.org/",
            "https://example.org/",
            "https://objects.githubusercontent.com:1234/",
        ] {
            assert!(!allowed_redirect(&url.parse().unwrap()));
        }
        assert!(allowed_redirect(
            &"https://release-assets.githubusercontent.com/a"
                .parse()
                .unwrap()
        ));
        assert_eq!(
            check_status(StatusCode::NOT_FOUND),
            Err(Problem::Unavailable)
        );
        assert_eq!(
            check_status(StatusCode::TOO_MANY_REQUESTS),
            Err(Problem::Limited)
        );
    }

    #[tokio::test]
    async fn staged_bytes_must_match_and_are_cleaned_up() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = AtomicU64::new(0);
        let package = Package {
            size: 3,
            sha256: ring::digest::digest(&SHA256, b"abc")
                .as_ref()
                .try_into()
                .unwrap(),
        };
        let send = |data: &'static str| {
            stage(
                http::Response::new(data).into(),
                package,
                dir.path(),
                &bytes,
            )
        };
        for data in ["ab", "aaaa", "cba"] {
            assert_eq!(send(data).await.unwrap_err(), Problem::Integrity);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
        let staged = send("abc").await.unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"abc");
        assert_eq!(bytes.load(Ordering::Relaxed), 3);
        drop(staged);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    #[ignore = "requires public GitHub API access"]
    async fn live_latest() {
        let result = latest().await;
        eprintln!("{result:?}");
        assert!(matches!(result, Ok(_) | Err(Problem::Unavailable)));
    }
}
