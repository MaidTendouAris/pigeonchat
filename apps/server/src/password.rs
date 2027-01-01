use anyhow::{Context, Result, ensure};
use pigeon_protocol::MAX_SERVER_PASSWORD;
use ring::{
    pbkdf2::{PBKDF2_HMAC_SHA256, derive, verify},
    rand::{SecureRandom, SystemRandom},
};
use std::num::NonZeroU32;

const ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();
const SALT_LEN: usize = 16;
const RECORD_LEN: usize = SALT_LEN + 32;

#[derive(Clone, PartialEq, Eq)]
pub struct ServerPassword([u8; RECORD_LEN]);

impl ServerPassword {
    pub fn hash(password: &str) -> Result<Self> {
        ensure!(
            Self::valid(password),
            "密码须为 1–{MAX_SERVER_PASSWORD} 字，且不能包含控制字符或全为空白"
        );
        let mut record = [0; RECORD_LEN];
        let (salt, digest) = record.split_at_mut(SALT_LEN);
        SystemRandom::new()
            .fill(salt)
            .map_err(|_| anyhow::anyhow!("无法生成密码盐"))?;
        derive(
            PBKDF2_HMAC_SHA256,
            ROUNDS,
            salt,
            password.as_bytes(),
            digest,
        );
        Ok(Self(record))
    }

    pub fn from_record(data: Vec<u8>) -> Result<Self> {
        data.try_into()
            .map(Self)
            .ok()
            .context("Invalid server password record")
    }

    pub fn record(&self) -> &[u8] {
        &self.0
    }

    pub fn matches(&self, password: &str) -> bool {
        let (salt, digest) = self.0.split_at(SALT_LEN);
        Self::valid(password)
            && verify(
                PBKDF2_HMAC_SHA256,
                ROUNDS,
                salt,
                password.as_bytes(),
                digest,
            )
            .is_ok()
    }

    fn valid(password: &str) -> bool {
        !password.trim().is_empty()
            && password.chars().count() <= MAX_SERVER_PASSWORD
            && !password.chars().any(char::is_control)
    }
}
