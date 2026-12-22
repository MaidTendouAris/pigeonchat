use super::*;
use std::fmt;

// Only owner responses contain settings. Never attach credentials to Policy,
// Activity, attachment cards, logs, or the local message cache.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct R2Settings {
    pub revision: u64,
    pub enabled: bool,
    pub endpoint: String,
    pub bucket: String,
    pub prefix: String,
    pub channels: bool,
    pub private: bool,
    pub keep_local: bool,
    pub capacity_mib: u32,
    pub min_kib: u32,
    pub max_mib: u32,
    pub url_seconds: u32,
}

impl Default for R2Settings {
    fn default() -> Self {
        Self {
            revision: 0,
            enabled: false,
            endpoint: String::new(),
            bucket: String::new(),
            prefix: "pigeonchat".into(),
            channels: true,
            private: false,
            keep_local: false,
            capacity_mib: 0,
            min_kib: 0,
            max_mib: 512,
            url_seconds: 300,
        }
    }
}

/// R2 uses a Base64-encoded binary digest, while attachment cards use hex.
pub fn r2_checksum(sha256: &str) -> Option<String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut bytes = [0u8; 32];
    hex::decode_to_slice(sha256, &mut bytes).ok()?;
    Some(STANDARD.encode(bytes))
}

pub fn r2_host(host: &str) -> bool {
    let Some(account) = host.strip_suffix(".r2.cloudflarestorage.com") else {
        return false;
    };
    let id = account
        .strip_suffix(".eu")
        .or_else(|| account.strip_suffix(".fedramp"))
        .unwrap_or(account);
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl R2Settings {
    pub fn normalize(&mut self) -> Result<()> {
        ensure!(self.capacity_mib > 0, "请填写 R2 总容量上限，至少 1 MiB");
        let value = self
            .endpoint
            .trim()
            .trim_end_matches('/')
            .to_ascii_lowercase();
        let host = value.strip_prefix("https://").unwrap_or(&value);
        self.endpoint = if host.len() == 32 {
            format!("{host}.r2.cloudflarestorage.com")
        } else {
            host.into()
        };
        ensure!(
            r2_host(&self.endpoint),
            "请输入 Cloudflare R2 的 HTTPS 端点或账户 ID"
        );
        self.bucket = self.bucket.trim().to_string();
        let b = &self.bucket;
        ensure!(
            (3..=63).contains(&b.len())
                && !b.starts_with('-')
                && !b.ends_with('-')
                && b.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
            "R2 存储桶名称无效"
        );
        self.prefix = self.prefix.trim().trim_matches('/').to_string();
        ensure!(
            self.prefix.len() <= 96
                && self.prefix.split('/').all(|s| !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))),
            "R2 前缀仅允许字母、数字、连字符、下划线和分层斜线"
        );
        ensure!(
            (30..=900).contains(&self.url_seconds)
                && (1..=4096).contains(&self.max_mib)
                && self.min_kib <= self.max_mib * 1024,
            "R2 附件大小或授权时长超出范围"
        );
        ensure!(
            !self.enabled || self.channels || self.private,
            "请选择至少一种 R2 附件范围"
        );
        Ok(())
    }
    pub fn includes(&self, f: &Offer) -> bool {
        self.enabled
            && f.route == Route::Upload
            && f.size >= u64::from(self.min_kib) * 1024
            && f.size <= mib(self.max_mib)
            && if f.target.room().is_some() {
                self.channels
            } else {
                self.private
            }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct R2Credentials {
    pub access_key: String,
    pub secret: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct R2Url(pub String);

macro_rules! redact {
    ($ty:ty) => {
        impl fmt::Debug for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("[redacted]")
            }
        }
    };
}
redact!(R2Credentials);
redact!(R2Url);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum R2Command {
    Save {
        settings: R2Settings,
        credentials: Option<R2Credentials>,
    },
    Check,
    Disable {
        revision: u64,
    },
    Clear {
        revision: u64,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct R2Status {
    pub settings: R2Settings,
    pub configured: bool,
    pub online: bool,
    /// None until this configuration has completed an upload attempt.
    #[serde(default)]
    pub last_upload: Option<bool>,
    pub checking: bool,
    pub error: String,
    pub stored: u64,
    pub bytes: u64,
    pub pending: u64,
    pub allocated: u64,
    pub downloads: u64,
    pub offloaded: u64,
    pub fallbacks: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routing_never_replaces_the_application_file_limit() {
        let settings = R2Settings {
            enabled: true,
            capacity_mib: 32,
            ..Default::default()
        };
        let mut p = Policy {
            enabled: true,
            channel: true,
            channel_media: Some(ChannelMedia {
                files: true,
                file_mib: 1,
                ..Default::default()
            }),
            ..Default::default()
        };
        let f = Offer {
            id: Uuid::new_v4(),
            name: "demo.bin".into(),
            sha256: "0".repeat(64),
            size: mib(1) + 1,
            route: Route::Upload,
            target: Target::Room(3),
            width: None,
            height: None,
            caption: String::new(),
        };
        assert!(settings.includes(&f));
        assert!(settings.includes(&Offer {
            name: "empty.txt".into(),
            size: 0,
            ..f.clone()
        }));
        assert!(
            !R2Settings {
                min_kib: 1,
                ..settings.clone()
            }
            .includes(&Offer {
                name: "empty.txt".into(),
                size: 0,
                ..f.clone()
            })
        );
        assert!(p.check(&f).is_err());
        p.channel_media.as_mut().unwrap().file_mib = 2;
        p.check(&f).unwrap();
        assert!(
            !R2Settings {
                max_mib: 1,
                ..settings.clone()
            }
            .includes(&f)
        );
        assert!(!settings.includes(&Offer {
            target: Target::User("bob".into()),
            ..f
        }));
    }

    #[test]
    fn accepts_only_cloudflare_hosts_and_safe_paths() {
        let mut s = R2Settings {
            endpoint: "a".repeat(32),
            bucket: "test-bucket".into(),
            capacity_mib: 128,
            ..Default::default()
        };
        assert!(
            R2Settings {
                capacity_mib: 0,
                ..s.clone()
            }
            .normalize()
            .is_err()
        );
        s.normalize().unwrap();
        assert_eq!(
            s.endpoint,
            format!("{}.r2.cloudflarestorage.com", "a".repeat(32))
        );
        for endpoint in [
            "http://localhost",
            "https://169.254.169.254",
            "https://example.com",
            "https://foo@localhost",
        ] {
            assert!(
                R2Settings {
                    endpoint: endpoint.into(),
                    ..s.clone()
                }
                .normalize()
                .is_err()
            );
        }
        for prefix in ["../files", "abc?secret", "a//b", "x%2fy", ""] {
            assert!(
                R2Settings {
                    prefix: prefix.into(),
                    ..s.clone()
                }
                .normalize()
                .is_err()
            );
        }
        let keys = R2Credentials {
            access_key: "hide-key".into(),
            secret: "hide-secret".into(),
        };
        assert!(!format!("{keys:?} {:?}", R2Url("hide-url".into())).contains("hide"));
    }
}
