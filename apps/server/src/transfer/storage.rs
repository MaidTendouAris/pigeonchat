use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::{fs, path::PathBuf};

#[derive(Clone)]
pub(super) struct Record {
    pub card: Card,
    pub blob: Uuid,
    pub ready: bool,
}
pub(super) struct Vault {
    pub db: Connection,
    dir: PathBuf,
    pub days: u16,
    pub records: HashMap<Uuid, Record>,
    pub fault: bool,
    pub pending: HashSet<Uuid>,
    pub suspended: bool,
}
fn directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    ensure!(path.symlink_metadata()?.is_dir(), "附件目录异常");
    Ok(())
}
impl Vault {
    pub fn open(root: &Path, days: u16) -> Result<(Self, Policy)> {
        Self::load(root, days, true)
    }
    fn load(root: &Path, days: u16, reconcile: bool) -> Result<(Self, Policy)> {
        let db = Connection::open(root.join("community.sqlite3"))?;
        db.execute_batch("PRAGMA busy_timeout=500;
          PRAGMA secure_delete=ON;
          PRAGMA foreign_keys=ON;
          CREATE TABLE IF NOT EXISTS attachments(id TEXT PRIMARY KEY,blob TEXT NOT NULL UNIQUE,card TEXT NOT NULL,ready INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS file_sequence(n INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL UNIQUE REFERENCES attachments(id) ON DELETE CASCADE);
          CREATE TABLE IF NOT EXISTS file_cursor(member TEXT NOT NULL REFERENCES users(id),room INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,n INTEGER NOT NULL,PRIMARY KEY(member,room));
          CREATE INDEX IF NOT EXISTS file_cursor_sequence ON file_cursor(n);
          CREATE TRIGGER IF NOT EXISTS file_cursor_cleanup AFTER DELETE ON file_sequence BEGIN
            DELETE FROM file_cursor WHERE n < coalesce((SELECT min(n) FROM file_sequence),9223372036854775807);
          END;
          CREATE TRIGGER IF NOT EXISTS file_post AFTER UPDATE OF ready ON attachments WHEN NEW.ready=1 AND OLD.ready=0 BEGIN
            INSERT INTO file_sequence(id) VALUES(NEW.id);
          END;
          INSERT INTO file_sequence(id) SELECT id FROM attachments WHERE ready=1 AND id NOT IN (SELECT id FROM file_sequence) ORDER BY rowid;
          CREATE TABLE IF NOT EXISTS file_retired(id TEXT PRIMARY KEY REFERENCES attachments(id) ON DELETE CASCADE);
          CREATE TABLE IF NOT EXISTS file_usage(day INTEGER PRIMARY KEY, incoming INTEGER NOT NULL,outgoing INTEGER NOT NULL,paid INTEGER NOT NULL);")?;
        let policy = db
            .query_row("SELECT value FROM meta WHERE key='files_v1'", [], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
            .map(|s| serde_json::from_str::<Policy>(&s))
            .transpose()?
            .unwrap_or_default();
        policy.validate()?;
        let mut records = HashMap::new();
        {
            let mut query = db.prepare("SELECT blob,card,ready FROM attachments")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let card: Card = serde_json::from_str(&row.get::<_, String>(1)?)?;
                let record = Record {
                    blob: row.get::<_, String>(0)?.parse()?,
                    ready: row.get(2)?,
                    card,
                };
                records.insert(record.card.file.id, record);
            }
        }
        let suspended = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key='files_hold')",
            [],
            |r| r.get(0),
        )?;
        let mut pending = HashSet::new();
        {
            let mut q = db.prepare("SELECT id FROM file_retired")?;
            for row in q.query_map([], |r| r.get::<_, String>(0))? {
                pending.insert(row?.parse()?);
            }
        }
        let mut v = Self {
            db,
            records,
            days,
            dir: root.join("attachments"),
            fault: false,
            pending,
            suspended,
        };
        // Do not treat an existing, unrelated directory on an upgraded
        // server as a collection of orphaned transfer objects.
        let initialized = v.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key='files_initialized')",
            [],
            |r| r.get::<_, bool>(0),
        )?;
        if reconcile && (initialized || !v.records.is_empty()) {
            v.fault = v.reconcile().is_err()
        }
        Ok((v, policy))
    }
    pub fn unread(&self, member: &str) -> Result<HashSet<Uuid>> {
        let mut stmt=self.db.prepare("SELECT s.id FROM file_sequence s JOIN attachments a ON a.id=s.id
            LEFT JOIN file_cursor c ON c.member=?1 AND c.room=json_extract(a.card,'$.file.target.Room')
            WHERE s.n>coalesce(c.n,0) AND json_extract(a.card,'$.file.target.Room') IS NOT NULL")?;
        let mut rows = stmt.query([member])?;
        let mut result = HashSet::new();
        while let Some(r) = rows.next()? {
            result.insert(r.get::<_, String>(0)?.parse()?);
        }
        Ok(result)
    }
    pub fn seen(&self, member: &str, room: i64) -> Result<()> {
        self.db.execute("INSERT OR REPLACE INTO file_cursor SELECT ?1,?2,max(n) FROM file_sequence HAVING max(n) IS NOT NULL",params![member,room])?;
        Ok(())
    }
    pub fn audit(&self, actor: &str, action: &str, target: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO audit(at,actor,action,target) VALUES(?1,?2,?3,?4)",
            params![now(), actor, action, target],
        )?;
        Ok(())
    }
    pub fn configure(&self, actor: &str, p: &Policy, suspend: bool) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta VALUES('files_v1',?1)",
            [serde_json::to_string(p)?],
        )?;
        if suspend {
            tx.execute("INSERT OR REPLACE INTO meta VALUES('files_hold',1)", [])?;
        }
        self.audit(actor, "files_policy", &p.revision.to_string())?;
        tx.commit()?;
        Ok(())
    }
    fn prepare(&self) -> Result<()> {
        directory(&self.dir)?;
        for folder in ["incoming", "objects"] {
            directory(&self.dir.join(folder))?;
        }
        Ok(())
    }
    pub fn path(&self, blob: Uuid, ready: bool) -> PathBuf {
        self.dir
            .join(if ready { "objects" } else { "incoming" })
            .join(blob.to_string())
    }
    fn reconcile(&mut self) -> Result<()> {
        self.prepare()?;
        for ready in [true, false] {
            let expected: HashSet<_> = self
                .records
                .values()
                .filter(|r| r.ready == ready)
                .map(|r| r.blob)
                .collect();
            let folder = self.dir.join(if ready { "objects" } else { "incoming" });
            for entry in fs::read_dir(folder)? {
                let entry = entry?;
                if let Ok(blob) = entry.file_name().to_string_lossy().parse::<Uuid>()
                    && !expected.contains(&blob)
                    && entry.file_type()?.is_file()
                {
                    fs::remove_file(entry.path())?;
                }
            }
        }
        for r in self.records.values_mut().filter(|r| r.ready) {
            let missing = regular(&self.dir.join("objects").join(r.blob.to_string())).ok()
                != Some(r.card.file.size);
            r.card.unavailable = missing.then(|| "备份缺少附件或文件损坏，请重新上传".into());
        }
        Ok(())
    }
    pub fn counters(&self) -> (u64, u64) {
        let mut used = 0;
        let mut reserved = 0;
        for r in self.records.values() {
            if r.ready {
                used += r.card.file.size
            } else {
                reserved += r.card.file.size
            }
        }
        (used, reserved)
    }
    pub fn free(&self) -> Option<u64> {
        free_space(self.dir.parent()?).ok()
    }
    pub fn reserve(&mut self, card: Card, p: &Policy) -> Result<()> {
        ensure!(!self.fault, "留存目录异常，请服主修复后重启");
        let f = &card.file;
        let size = f.size;
        let mut personal = size;
        let mut count = 1;
        let mut room = size;
        let mut recipient = 0;
        let mut from = 0;
        for r in self.records.values() {
            if r.card.sender == card.sender {
                personal += r.card.file.size;
                count += 1;
            }
            if r.card.file.target == f.target {
                room += r.card.file.size;
                recipient += 1;
                if r.card.sender == card.sender {
                    from += 1
                }
            }
        }
        ensure!(
            personal <= mib(p.user_mib) && count <= p.user_count,
            "个人留存容量或文件数不足"
        );
        if f.target.room().is_some() {
            ensure!(room <= mib(p.channel_mib), "频道留存容量不足");
        } else {
            ensure!(
                recipient < 32 && from < 5,
                "收件人附件已满，或你已投递 5 个附件"
            );
        }
        let (used, reserved) = self.counters();
        ensure!(
            self.records.len() < p.count as usize && used + reserved + size <= mib(p.total_mib),
            "服务器留存容量或文件数不足"
        );
        // Free space already excludes bytes present on disk. Only remaining
        // growth is reserved against it, separately from logical quota.
        let growth: u64 = self
            .records
            .values()
            .filter(|r| !r.ready)
            .map(|r| {
                let written = regular(&self.path(r.blob, false)).unwrap_or(0);
                r.card.file.size.saturating_sub(written)
            })
            .sum();
        ensure!(
            self.free().unwrap_or(0) >= mib(p.free_mib) + growth + size,
            "服务器磁盘安全余量不足"
        );
        self.prepare().context("无法创建留存目录")?;
        self.db.execute(
            "INSERT OR IGNORE INTO meta VALUES('files_initialized',1)",
            [],
        )?;
        let id = f.id;
        let blob = Uuid::new_v4();
        self.db.execute(
            "INSERT INTO attachments VALUES(?1,?2,?3,0)",
            params![
                id.to_string(),
                blob.to_string(),
                serde_json::to_string(&card)?
            ],
        )?;
        self.records.insert(
            id,
            Record {
                card,
                blob,
                ready: false,
            },
        );
        Ok(())
    }
    pub fn commit(&mut self, id: Uuid, p: &Policy) -> Result<Card> {
        let r = self.records.get(&id).context("留存预留已撤销")?;
        ensure!(!r.ready && r.card.expires > now(), "上传已超时");
        let src = self.path(r.blob, false);
        let dest = self.path(r.blob, true);
        ensure!(regular(&src)? == r.card.file.size, "上传长度不符");
        let mut card = r.card.clone();
        card.created = now();
        card.expires = card.created + 3600 * i64::from(p.hours.min(u32::from(self.days) * 24));
        fs::rename(&src, &dest)?;
        if let Err(e) = self.db.execute(
            "UPDATE attachments SET ready=1,card=?2 WHERE id=?1",
            params![id.to_string(), serde_json::to_string(&card)?],
        ) {
            if fs::rename(dest, src).is_err() {
                self.fault = true;
            }
            return Err(e.into());
        }
        self.records.insert(
            id,
            Record {
                card: card.clone(),
                blob: r.blob,
                ready: true,
            },
        );
        Ok(card)
    }
    pub fn remove(&mut self, id: Uuid) -> Result<()> {
        let r = self.records.get(&id).context("附件已移除")?;
        self.db.execute(
            "INSERT OR IGNORE INTO file_retired(id) VALUES(?1)",
            [id.to_string()],
        )?;
        self.prepare()?;
        if let Err(e) = fs::remove_file(self.path(r.blob, r.ready))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e).context("附件清理失败，未释放配额");
        }
        self.db
            .execute("DELETE FROM attachments WHERE id=?1", [id.to_string()])?;
        self.records.remove(&id);
        Ok(())
    }
    pub fn expired(&self, r: &Record, view: &View) -> bool {
        r.card.expires <= now()
            || self.days == 0
            || r.card.created + 86400 * i64::from(self.days) <= now()
            || r.card
                .file
                .target
                .room()
                .is_some_and(|room| !view.rooms.contains(&room))
    }
    pub fn preview(&self, p: &Policy, busy: &HashSet<Uuid>, manual: bool) -> Vec<(Uuid, u64)> {
        let (used, reserved) = self.counters();
        let mut total = used + reserved;
        let max = mib(p.total_mib);
        if !manual && total * 100 < max * u64::from(p.high) {
            return vec![];
        }
        let mut candidates: Vec<_> = self
            .records
            .values()
            .filter(|r| r.ready && !busy.contains(&r.card.file.id))
            .collect();
        candidates.sort_by_key(|r| {
            (
                std::cmp::Reverse(r.card.file.size),
                r.card.created,
                r.card.file.id,
            )
        });
        let mut plan = vec![];
        for r in candidates {
            if total * 100 <= max * u64::from(p.low) && (!manual || !plan.is_empty()) {
                break;
            }
            total -= r.card.file.size;
            plan.push((r.card.file.id, r.card.file.size));
            if plan.len() == 128 {
                break;
            }
        }
        plan
    }
}

impl crate::Server {
    pub fn backup_full(root: &Path, destination: &Path) -> Result<()> {
        ensure!(root.join("community.sqlite3").is_file(), "没有服务器数据库");
        let _lock = crate::lock_data_directory(root)?;
        let settings = crate::Settings::load(root)?;
        let (v, _) = Vault::load(root, settings.history_days, false)?;
        ensure!(!v.fault, "附件目录异常");
        fs::create_dir(destination).context("请使用全新的备份目录")?;
        let db = destination.join("community.sqlite3");
        crate::Store::backup(&root.join("community.sqlite3"), &db)?;
        let copy = Connection::open(db)?;
        copy.execute_batch("DELETE FROM attachments WHERE ready=0 OR id IN (SELECT id FROM file_retired); DELETE FROM file_retired;")?;
        for file in ["server.json", "tls.json"] {
            fs::copy(root.join(file), destination.join(file))?;
        }
        let folder = destination.join("attachments").join("objects");
        fs::create_dir_all(&folder)?;
        for r in v.records.values().filter(|r| {
            r.ready && r.card.unavailable.is_none() && !v.pending.contains(&r.card.file.id)
        }) {
            let src = v.path(r.blob, true);
            ensure!(regular(&src)? == r.card.file.size, "备份源缺少附件");
            fs::copy(src, folder.join(r.blob.to_string()))?;
        }
        fs::write(destination.join("backup.complete"), b"1")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn card(bytes: u64, when: i64, sender: &str, room: i64) -> Card {
        Card {
            sender: sender.into(),
            author: "test".into(),
            created: when,
            expires: now() + 100,
            file: Offer {
                id: Uuid::new_v4(),
                target: Target::Room(room),
                route: Route::Upload,
                name: "A.dat".into(),
                caption: String::new(),
                sha256: "0".repeat(64),
                size: bytes,
            },
            unavailable: None,
        }
    }
    #[test]
    fn pressure_releases_largest_then_oldest_skips_active_and_stops_at_low() -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::Store::open(&dir.path().join("community.sqlite3"), 7)?;
        let (mut v, mut p) = Vault::open(dir.path(), 7)?;
        p.total_mib = 100;
        let mut ids = vec![];
        for (i, n) in [10, 15, 15, 12, 12, 12, 12].into_iter().enumerate() {
            let c = card(mib(n), i as i64, "a", 1);
            ids.push(c.file.id);
            v.records.insert(
                c.file.id,
                Record {
                    card: c,
                    blob: Uuid::new_v4(),
                    ready: true,
                },
            );
        }
        assert_eq!(
            v.preview(&p, &HashSet::new(), false),
            vec![(ids[1], mib(15)), (ids[2], mib(15))]
        );
        assert_eq!(
            v.preview(&p, &HashSet::from([ids[1]]), false),
            vec![(ids[2], mib(15)), (ids[3], mib(12))]
        );
        v.records.remove(&ids[2]);
        assert!(v.preview(&p, &HashSet::new(), false).is_empty());
        Ok(())
    }
    #[test]
    fn reservations_include_partials_and_failed_cleanup_never_releases_space() -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::Store::open(&dir.path().join("community.sqlite3"), 7)?;
        let (mut v, mut p) = Vault::open(dir.path(), 7)?;
        p.free_mib = 1;
        p.total_mib = 10;
        p.user_mib = 6;
        p.channel_mib = 7;
        let a = card(mib(5), now(), "a", 1);
        let id = a.file.id;
        v.reserve(a, &p)?;
        assert!(v.reserve(card(mib(2), now(), "a", 2), &p).is_err());
        assert!(v.reserve(card(mib(3), now(), "b", 1), &p).is_err());
        assert!(v.reserve(card(mib(6), now(), "b", 2), &p).is_err());
        p.free_mib = 16_777_216;
        assert!(v.reserve(card(0, now(), "b", 2), &p).is_err());
        let file = v.path(v.records[&id].blob, false);
        fs::create_dir(file)?;
        assert!(v.remove(id).is_err());
        assert_eq!(v.counters(), (0, mib(5)));
        Ok(())
    }
}
