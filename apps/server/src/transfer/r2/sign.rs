//! SigV4 query signing for Cloudflare R2. Paths are generated locally from
//! validated ASCII bucket/prefix segments and a random object UUID.
use super::*;
use ring::{digest, hmac};

fn mac(key: &[u8], value: &str) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), value.as_bytes())
}

impl Config {
    pub(super) fn sign(&self, method: &str, key: &str, size: u64, ttl: u32) -> R2Url {
        self.sign_checked(method, key, size, ttl, None, false)
    }
    pub(super) fn sign_checked(
        &self,
        method: &str,
        key: &str,
        size: u64,
        ttl: u32,
        checksum: Option<&str>,
        probe: bool,
    ) -> R2Url {
        let time = (chrono::Utc::now() + chrono::Duration::seconds(self.skew))
            .format("%Y%m%dT%H%M%SZ")
            .to_string();
        let day = &time[..8];
        let cfg = &self.settings;
        let host = &cfg.endpoint;
        let path = if key.is_empty() {
            format!("/{}", cfg.bucket)
        } else {
            format!("/{}/{key}", cfg.bucket)
        };
        let scope = format!("{day}/auto/s3/aws4_request");
        let credential = format!("{}%2F{}", self.keys.access_key, scope.replace('/', "%2F"));
        let (names, headers) = if probe {
            debug_assert_eq!(method, "GET");
            (
                "host;range;x-amz-checksum-mode",
                format!("host:{host}\nrange:bytes=0-0\nx-amz-checksum-mode:ENABLED\n"),
            )
        } else if let Some(sum) = checksum {
            debug_assert_eq!(method, "PUT");
            (
                "content-length;host;if-none-match;x-amz-checksum-sha256",
                format!(
                    "content-length:{size}\nhost:{host}\nif-none-match:*\nx-amz-checksum-sha256:{sum}\n"
                ),
            )
        } else if method == "PUT" {
            (
                "content-length;host;if-none-match",
                format!("content-length:{size}\nhost:{host}\nif-none-match:*\n"),
            )
        } else {
            ("host", format!("host:{host}\n"))
        };
        let algorithm = "AWS4-HMAC-SHA256";
        let query = format!(
            "X-Amz-Algorithm={algorithm}&X-Amz-Credential={credential}&X-Amz-Date={time}&X-Amz-Expires={ttl}&X-Amz-SignedHeaders={}",
            names.replace(';', "%3B")
        );
        let canonical = format!("{method}\n{path}\n{query}\n{headers}\n{names}\nUNSIGNED-PAYLOAD");
        let hash = hex::encode(digest::digest(&digest::SHA256, canonical.as_bytes()));
        let to_sign = format!("{algorithm}\n{time}\n{scope}\n{hash}");
        let date = mac(format!("AWS4{}", self.keys.secret).as_bytes(), day);
        let region = mac(date.as_ref(), "auto");
        let service = mac(region.as_ref(), "s3");
        let signing = mac(service.as_ref(), "aws4_request");
        let signature = hex::encode(mac(signing.as_ref(), &to_sign));
        R2Url(format!(
            "https://{host}{path}?{query}&X-Amz-Signature={signature}"
        ))
    }
}
