//! R2 distributes verified retained objects. Local files remain available
//! during provider outages. Only the file scheduler mutates the ledger.
mod sign;
#[cfg(test)]
mod tests;
use super::*;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Serialize, Deserialize)]
struct Config {
    settings: R2Settings,
    keys: R2Credentials,
    // A short-lived PUT must work even if the host clock runs slightly slow.
    // Only trust Date on an authenticated HTTPS response from the configured bucket.
    #[serde(skip)]
    skew: i64,
}

impl Config {
    fn validate(&mut self) -> Result<()> {
        self.settings.normalize()?;
        ensure!(
            self.keys.access_key.len() == 32
                && self.keys.access_key.bytes().all(|c| c.is_ascii_hexdigit())
                && self.keys.secret.len() == 64
                && self.keys.secret.bytes().all(|c| c.is_ascii_hexdigit()),
            "请填写 R2 访问密钥 ID 和机密访问密钥"
        );
        Ok(())
    }
    fn origin(&self) -> String {
        format!("{}/{}", self.settings.endpoint, self.settings.bucket)
    }
}

#[cfg(windows)]
fn seal(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    pigeon_protocol::dpapi(bytes, encrypt, "R2 凭据")
}
#[cfg(not(windows))]
fn seal(bytes: &[u8], _: bool) -> Result<Vec<u8>> {
    Ok(bytes.to_vec())
}

fn load(path: &Path) -> Result<Config> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() < 65536, "R2 配置文件异常");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "R2 配置文件权限过宽"
        );
    }
    let mut cfg: Config = serde_json::from_slice(&seal(&fs::read(path)?, false)?)?;
    cfg.validate()?;
    Ok(cfg)
}

fn persist(path: &Path, cfg: &Config) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("配置路径无效")?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    temp.write_all(&seal(&serde_json::to_vec(cfg)?, true)?)?;
    temp.as_file().sync_all()?;
    temp.persist(path).context("保存 R2 配置失败")?;
    Ok(())
}

pub(super) fn http() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::LazyLock<reqwest::Result<reqwest::Client>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(6))
                .read_timeout(Duration::from_secs(20))
                .build()
        });
    CLIENT
        .as_ref()
        .map_err(|_| anyhow::anyhow!("R2 HTTPS 初始化失败"))
}

pub(super) struct Object {
    pub url: R2Url,
    pub key: String,
    pub keep_local: bool,
    pub verified: Arc<AtomicBool>,
    pub deadline: u64,
    checksum: bool,
    revision: u64,
}
pub(super) struct Fetch {
    pub probes: Option<(R2Url, R2Url)>,
    pub keep_local: bool,
    pub url: R2Url,
    pub verified: Arc<AtomicBool>,
}

enum Work {
    Check(u64, bool, String, i64),
    Delete(String, bool),
}

pub(super) struct Cloud {
    path: PathBuf,
    config: Option<Config>,
    status: R2Status,
    next_check: Instant,
    next_clean: Instant,
    notify_after: Option<Instant>,
    work: Option<oneshot::Receiver<Work>>,
    ledger: bool,
}

impl Cloud {
    pub fn open(root: &Path, v: &Vault) -> Self {
        let path = root.join("r2.credentials");
        let ledger=v.db.execute_batch("CREATE TABLE IF NOT EXISTS file_r2(
            object TEXT PRIMARY KEY,origin TEXT NOT NULL, blob TEXT NOT NULL,
            size INTEGER NOT NULL, verified INTEGER NOT NULL DEFAULT 0, retry_after INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS file_r2_blob ON file_r2(blob,verified);").is_ok();
        let config = load(&path).ok();
        let mut status = R2Status::default();
        if let Some(c) = &config {
            status.settings = c.settings.clone();
            status.configured = true;
        } else if path.exists() {
            status.error = "R2 凭据不可读，请重新配置".into();
        }
        if !ledger {
            status.error = "R2 索引不可用".into();
        }
        Self {
            path,
            config,
            status,
            next_check: Instant::now(),
            next_clean: Instant::now(),
            notify_after: None,
            work: None,
            ledger,
        }
    }
    pub fn status(&self, v: &Vault) -> Box<R2Status> {
        let mut s = self.status.clone();
        if self.ledger {
            let origin = self.config.as_ref().map(Config::origin).unwrap_or_default();
            s.allocated = allocated(v, &origin).unwrap_or(u64::MAX);
            (s.stored,s.bytes,s.pending)=v.db.query_row(
                "SELECT count(*) FILTER(WHERE live),coalesce(sum(size) FILTER(WHERE live),0),count(*) FILTER(WHERE NOT live)
                FROM (SELECT r.size, (r.verified=1 AND a.ready IS 1 AND r.origin=?1) live
                FROM file_r2 r LEFT JOIN attachments a ON a.blob=r.blob)",[origin],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap_or_default();
        }
        Box::new(s)
    }

    pub fn command(&mut self, cmd: R2Command, v: &Vault, actor: &str) -> Result<()> {
        let revision = self.status.settings.revision;
        let check = |rev| ensure_revision(rev, revision);
        match cmd {
            R2Command::Save {
                mut settings,
                credentials,
            } => {
                ensure!(self.ledger, "R2 索引不可用");
                check(settings.revision)?;
                settings.revision = revision.checked_add(1).context("R2 策略版本无效")?;
                let keys = credentials
                    .or_else(|| self.config.as_ref().map(|c| c.keys.clone()))
                    .context("请填写 R2 访问密钥 ID 和机密访问密钥")?;
                let mut cfg = Config {
                    settings,
                    keys,
                    skew: 0,
                };
                cfg.validate()?;
                v.audit(actor, "r2_configure", "")?;
                persist(&self.path, &cfg)?;
                self.status.settings = cfg.settings.clone();
                self.config = Some(cfg);
                self.status.configured = true;
            }
            R2Command::Disable { revision: rev } => {
                check(rev)?;
                let c = self.config.as_mut().context("请先配置 R2")?;
                let mut settings = c.settings.clone();
                settings.enabled = false;
                settings.revision += 1;
                v.audit(actor, "r2_disable", "")?;
                let cfg = Config {
                    settings,
                    keys: c.keys.clone(),
                    skew: c.skew,
                };
                persist(&self.path, &cfg)?;
                self.status.settings = cfg.settings.clone();
                *c = cfg;
            }
            R2Command::Check => {
                ensure!(self.config.is_some(), "请先配置 R2");
                ensure!(self.work.is_none(), "R2 正在检查或清理，请稍后再试");
                self.probe();
                return Ok(());
            }
            R2Command::Clear { revision: rev } => {
                check(rev)?;
                v.audit(actor, "r2_clear", "")?;
                if self.path.try_exists()? {
                    fs::remove_file(&self.path)?;
                }
                self.config = None;
                self.status = R2Status::default();
                self.status.settings.revision = revision + 1;
            }
        }
        self.status.online = false;
        self.status.last_upload = None;
        self.status.checking = false;
        self.status.error.clear();
        self.next_check = Instant::now();
        if self.status.settings.enabled && self.work.is_none() {
            self.probe();
        }
        Ok(())
    }

    fn probe(&mut self) {
        let Some(cfg) = &self.config else { return };
        let url = cfg.sign("HEAD", "", 0, 600);
        let rev = cfg.settings.revision;
        let (tx, rx) = oneshot::channel();
        self.status.checking = true;
        self.work = Some(rx);
        tokio::spawn(async move {
            let mut skew = 0;
            let (ok, err) = match http() {
                Ok(client) => match client.head(&url.0).send().await {
                    Ok(r) if r.status().is_success() => {
                        if let Some(date) = r
                            .headers()
                            .get(reqwest::header::DATE)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| chrono::DateTime::parse_from_rfc2822(s).ok())
                        {
                            let delta = date.timestamp() - now();
                            if delta.abs() <= 300 {
                                skew = delta;
                            }
                            #[cfg(debug_assertions)]
                            eprintln!("R2 clock offset: {delta}s");
                        }
                        (true, String::new())
                    }
                    Ok(r) => (false, format!("R2 HTTP {}", r.status().as_u16())),
                    Err(_) => (false, "R2 网络不可达".into()),
                },
                Err(_) => (false, "R2 HTTPS 初始化失败".into()),
            };
            let _ = tx.send(Work::Check(rev, ok, err, skew));
        });
    }

    // Send the owner a fresh usage summary after a burst of transfers.
    fn notify_usage(&mut self) {
        self.notify_after
            .get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
    }

    // Called with the file runtime entered. Never wait for HTTP on the actor.
    pub fn tick(&mut self, v: &Vault, tasks: &VecDeque<Task>) -> bool {
        if !self.ledger {
            return false;
        }
        let mut changed = self.notify_after.is_some_and(|t| Instant::now() >= t);
        if changed {
            self.notify_after = None;
        }
        if let Some(rx) = &mut self.work {
            match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return changed,
                Ok(Work::Check(rev, ok, err, skew)) if rev == self.status.settings.revision => {
                    if let Some(cfg) = self.config.as_mut() {
                        cfg.skew = skew;
                    }
                    self.status.checking = false;
                    self.status.online = ok;
                    self.status.error = err;
                    self.next_check =
                        Instant::now() + Duration::from_secs(if ok { 300 } else { 60 });
                    changed = true;
                }
                Ok(Work::Delete(key, ok)) => {
                    if ok {
                        let _ = v.db.execute("DELETE FROM file_r2 WHERE object=?1", [key]);
                    } else {
                        self.next_clean = Instant::now() + Duration::from_secs(60);
                        self.status.error = "R2 清理失败，将自动重试".into();
                    }
                    changed = true;
                }
                Err(_) => {
                    self.status.checking = false;
                    self.next_check = Instant::now() + Duration::from_secs(60);
                }
                _ => {}
            }
            self.work = None;
        }
        let Some(cfg) = &self.config else {
            return changed;
        };
        if cfg.settings.enabled && self.next_check <= Instant::now() {
            self.probe();
        } else if self.next_clean <= Instant::now() {
            self.next_clean = Instant::now() + Duration::from_secs(2);
            let key=v.db.query_row("SELECT object FROM file_r2 r WHERE origin=?1 AND retry_after<=?2 AND
                (verified=0 OR NOT EXISTS(SELECT 1 FROM attachments a WHERE a.blob=r.blob AND a.ready=1)) LIMIT 1",
                params![cfg.origin(),now()],|r|r.get::<_,String>(0)).ok();
            if let Some(key) = key
                && !tasks
                    .iter()
                    .any(|t| t.r2.as_ref().is_some_and(|o| o.key == key))
                && valid_object(&key)
            {
                let url = cfg.sign("DELETE", &key, 0, 60);
                let (tx, rx) = oneshot::channel();
                self.work = Some(rx);
                tokio::spawn(async move {
                    let ok = match http() {
                        Ok(c) => c.delete(&url.0).send().await.is_ok_and(|r| {
                            r.status().is_success() || r.status() == reqwest::StatusCode::NOT_FOUND
                        }),
                        Err(_) => false,
                    };
                    let _ = tx.send(Work::Delete(key, ok));
                });
            }
        }
        changed
    }

    pub fn prefer_remote(&self, v: &Vault, f: &Offer) -> bool {
        self.status.online
            && self.status.settings.includes(f)
            && !self.status.settings.keep_local
            && self.config.as_ref().is_some_and(|cfg| {
                allocated(v, &cfg.origin())
                    .is_ok_and(|n| n.saturating_add(f.size) <= mib(cfg.settings.capacity_mib))
            })
    }
    pub fn download_key(&self, v: &Vault, f: &Offer) -> Option<String> {
        let cfg = self.config.as_ref()?;
        let blob = v.records.get(&f.id)?.blob;
        if !self.status.online
            || !cfg.settings.enabled
            || (!cfg.settings.includes(f) && !v.cloud_only.contains(&blob))
        {
            return None;
        }
        let key: String =
            v.db.query_row(
                "SELECT object FROM file_r2 WHERE blob=?1 AND origin=?2 AND verified=1",
                params![blob.to_string(), cfg.origin()],
                |r| r.get(0),
            )
            .optional()
            .ok()??;
        valid_object(&key).then_some(key)
    }
    pub fn grant(&mut self, v: &Vault, t: &Task, checksum: bool) -> Option<Object> {
        let cfg = self.config.as_ref()?;
        let s = &cfg.settings;
        let f = &t.card.file;
        let blob = v.records.get(&f.id)?.blob;
        let checksum = if checksum && t.route == Route::Upload {
            Some(r2_checksum(&f.sha256)?)
        } else {
            None
        };
        let (key, method) = match t.route {
            Route::Upload => {
                // Resume non-empty local partials through the regular verified stream.
                if !self.status.online
                    || !s.includes(f)
                    || regular(&v.path(blob, false)).unwrap_or(0) > 0
                {
                    return None;
                }
                let key = format!("{}/{}", s.prefix, Uuid::new_v4());
                if !reserve_object(v, cfg, &key, blob, f.size).unwrap_or(false) {
                    self.status.fallbacks += 1;
                    self.notify_usage();
                    return None;
                }
                (key, "PUT")
            }
            Route::Download => (self.download_key(v, f)?, "GET"),
            _ => return None,
        };
        let object = Object {
            url: cfg.sign_checked(
                method,
                &key,
                f.size,
                s.url_seconds,
                checksum.as_deref(),
                false,
            ),
            checksum: checksum.is_some(),
            key,
            keep_local: s.keep_local,
            revision: s.revision,
            verified: Default::default(),
            deadline: u64::from(s.url_seconds) + 60,
        };
        if t.route == Route::Upload {
            self.notify_usage();
        }
        Some(object)
    }
    pub fn fetch(&self, obj: &Object) -> Option<Fetch> {
        let cfg = self.config.as_ref()?;
        if cfg.settings.revision != obj.revision || !cfg.settings.enabled || !self.status.online {
            return None;
        }
        Some(Fetch {
            probes: (obj.checksum && !obj.keep_local).then(|| {
                (
                    cfg.sign("HEAD", &obj.key, 0, 120),
                    cfg.sign_checked("GET", &obj.key, 0, 120, None, true),
                )
            }),
            keep_local: obj.keep_local,
            url: cfg.sign("GET", &obj.key, 0, 120),
            verified: obj.verified.clone(),
        })
    }
    pub fn finished(&mut self, t: &Task, success: bool) {
        let Some(obj) = &t.r2 else { return };
        self.notify_usage();
        let verified = obj.verified.load(Ordering::Relaxed);
        if success && t.route == Route::Upload && obj.revision == self.status.settings.revision {
            self.status.last_upload = Some(verified);
        }
        if success && verified {
            if t.route == Route::Download {
                self.status.downloads += 1;
                self.status.offloaded += t.card.file.size;
            }
        } else if success {
            self.status.fallbacks += 1;
            self.next_check = self
                .next_check
                .min(Instant::now() + Duration::from_secs(60));
        }
    }
}

fn allocated(v: &Vault, origin: &str) -> Result<u64> {
    Ok(v.db.query_row(
        "SELECT coalesce(sum(size),0) FROM file_r2 WHERE origin=?1",
        [origin],
        |r| r.get(0),
    )?)
}

// Reserve before disclosing a signed URL. In-flight uploads, failed PUTs,
// revoked objects and pending deletes all count until cleanup is acknowledged.
// Changing the prefix or rotating a key does not reset a bucket's usage.
fn reserve_object(v: &Vault, cfg: &Config, key: &str, blob: Uuid, size: u64) -> Result<bool> {
    let cap = mib(cfg.settings.capacity_mib);
    Ok(v.db.execute("INSERT INTO file_r2(object,origin,blob,size,retry_after)
        SELECT ?1,?2,?3,?4,?5 WHERE ?4 <= ?6 - (SELECT coalesce(sum(size),0) FROM file_r2 WHERE origin=?2)",
        params![key,cfg.origin(),blob.to_string(),size,now()+i64::from(cfg.settings.url_seconds)+60,cap])?==1)
}

fn valid_object(key: &str) -> bool {
    key.rsplit_once('/').is_some_and(|(prefix, id)| {
        Uuid::parse_str(id).is_ok()
            && prefix.split('/').all(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            })
    })
}
fn ensure_revision(actual: u64, expected: u64) -> Result<()> {
    ensure!(actual == expected, "R2 策略版本已变化，请刷新后重试");
    Ok(())
}
