//! A disposable, per-profile cache. The server always authorizes the page and
//! supplies attachment metadata. No cache lookup grants access to a channel.
use crate::workspace::{FollowUp, VoiceNotice, VoiceNoticeKind, Workspace};
use anyhow::{Context as _, Result, ensure};
use pigeon_protocol::{HISTORY_PAGE, Message, TextState, files::*};
use rusqlite::{Connection, DatabaseName, OptionalExtension, blob::ZeroBlob, params};
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
};
use tempfile::TempDir;
use uuid::Uuid;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum VoiceLogEntry {
    Message(Box<Message>),
    Notice {
        member: String,
        joined: bool,
        at: i64,
    },
}

struct Store {
    db: Connection,
    limit: u64,
}
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}
fn tick() -> i64 {
    chrono::Utc::now().timestamp_micros()
}

impl Store {
    fn open(path: &Path, limit: u32) -> Result<Self> {
        if let Ok(m) = path.symlink_metadata() {
            ensure!(m.is_file(), "invalid cache path");
        }
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_millis(300))?;
        db.execute_batch(
            "PRAGMA auto_vacuum=FULL;
            PRAGMA journal_mode=DELETE; PRAGMA synchronous=NORMAL;
            PRAGMA cache_size=-2048; PRAGMA trusted_schema=OFF;
            CREATE TABLE IF NOT EXISTS entries (
                scope TEXT NOT NULL, room INTEGER NOT NULL,
                post INTEGER NOT NULL DEFAULT 0, media TEXT NOT NULL DEFAULT '',
                expires INTEGER NOT NULL DEFAULT 0, accessed INTEGER NOT NULL,
                payload BLOB NOT NULL, UNIQUE(scope,room,post,media));
            CREATE INDEX IF NOT EXISTS lru ON entries(accessed);
            CREATE INDEX IF NOT EXISTS expiry ON entries(expires) WHERE expires>0;
            CREATE TABLE IF NOT EXISTS media_dims (
                scope TEXT NOT NULL,
                media TEXT NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                accessed INTEGER NOT NULL,
                PRIMARY KEY(scope, media)
            );
            CREATE INDEX IF NOT EXISTS media_dims_lru ON media_dims(accessed);",
        )?;
        let mut store = Self { db, limit: 0 };
        store.resize(limit, false)?;
        Ok(store)
    }
    fn used(&self) -> Result<u64> {
        Ok(self.db.query_row(
            "SELECT page_count*page_size FROM pragma_page_count,pragma_page_size",
            [],
            |r| r.get(0),
        )?)
    }
    fn resize(&mut self, mib: u32, clear: bool) -> Result<()> {
        self.limit = mib as u64 * MIB;
        if clear || self.limit == 0 {
            self.db.execute("DELETE FROM entries", [])?;
            self.db.execute("DELETE FROM media_dims", [])?;
        }
        self.db.execute(
            "DELETE FROM entries WHERE expires>0 AND expires<=?1",
            [now()],
        )?;
        if self.limit > 0 {
            self.make_room(0)?;
            let page_size = self
                .db
                .query_row("PRAGMA page_size", [], |r| r.get::<_, u64>(0))?;
            self.db
                .pragma_update(None, "max_page_count", self.limit / page_size)?;
        }
        Ok(())
    }
    fn make_room(&self, bytes: u64) -> Result<()> {
        // Include SQLite pages, not only payloads. max_page_count is the final
        // backstop if an insert needs more index space than the estimate.
        ensure!(bytes + 65536 < self.limit, "cache entry too large");
        while self.used()? + bytes + 32768 > self.limit {
            let need = self.used()? + bytes + 32768 - self.limit;
            let removed=self.db.execute(
                "DELETE FROM entries WHERE rowid IN (
                   SELECT rowid FROM (
                     SELECT rowid,sum(length(payload)+256) OVER (ORDER BY accessed,rowid) AS running,length(payload)+256 AS n FROM entries
                   ) WHERE running-n < ?1)",[need])?;
            if removed == 0 {
                break;
            }
        }
        Ok(())
    }
    fn save_posts(&mut self, scope: &str, posts: &[Message]) -> Result<()> {
        if posts.is_empty() {
            return Ok(());
        }
        let data = posts
            .iter()
            .map(serde_json::to_vec)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        self.make_room(data.iter().map(|d| d.len() as u64 + 512).sum())?;
        let tx = self.db.transaction()?;
        for (m, bytes) in posts.iter().zip(data) {
            tx.execute("INSERT OR REPLACE INTO entries(scope,room,post,accessed,payload) VALUES(?,?,?,?,?)",
                params![scope,m.channel,m.id,tick(),bytes])?;
        }
        tx.commit()?;
        Ok(())
    }
    fn posts(&mut self, scope: &str, room: i64, before: Option<i64>) -> Result<Vec<Message>> {
        let tx = self.db.transaction()?;
        let mut posts = Vec::new();
        {
            let mut query=tx.prepare("SELECT post,payload FROM entries WHERE scope=? AND room=? AND post>0 AND post<? AND length(payload)<=65536 ORDER BY post DESC LIMIT ?")?;
            let mut rows = query.query(params![
                scope,
                room,
                before.unwrap_or(i64::MAX),
                HISTORY_PAGE
            ])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                if let Ok(m) = serde_json::from_slice::<Message>(r.get_ref(1)?.as_blob()?)
                    && m.channel == room
                    && m.id == id
                {
                    posts.push(m)
                }
            }
        }
        if let Some(m) = posts.last() {
            tx.execute(
                "UPDATE entries SET accessed=? WHERE scope=? AND room=? AND post>=? AND post<?",
                params![tick(), scope, room, m.id, before.unwrap_or(i64::MAX)],
            )?;
        }
        tx.commit()?;
        Ok(posts)
    }
    fn purge(&mut self, scope: &str, states: &[TextState]) -> Result<()> {
        let tx = self.db.transaction()?;
        let rooms = tx
            .prepare(
                "SELECT DISTINCT room FROM entries WHERE scope=? AND media NOT LIKE 'voice:%'",
            )?
            .query_map([scope], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for room in rooms {
            if let Some(state) = states.iter().find(|s| s.channel == room) {
                tx.execute("DELETE FROM entries WHERE scope=? AND room=? AND post>0 AND (post<? OR post>?)",params![scope,room,state.oldest,state.latest])?;
            } else {
                tx.execute(
                    "DELETE FROM entries WHERE scope=? AND room=? AND media NOT LIKE 'voice:%'",
                    params![scope, room],
                )?;
            }
        }
        tx.execute(
            "DELETE FROM entries WHERE expires>0 AND expires<=?",
            [now()],
        )?;
        tx.commit()?;
        Ok(())
    }
    fn save_voice(
        &mut self,
        scope: &str,
        room: i64,
        key: &str,
        entry: &VoiceLogEntry,
    ) -> Result<()> {
        if self.limit == 0 {
            return Ok(());
        }
        let bytes = serde_json::to_vec(entry)?;
        self.make_room(bytes.len() as u64 + 512)?;
        self.db.execute(
            "INSERT OR REPLACE INTO entries(scope,room,post,media,expires,accessed,payload) VALUES(?,?,0,?,0,?,?)",
            params![scope, room, key, tick(), bytes],
        )?;
        Ok(())
    }
    fn load_voice(&mut self, scope: &str, room: i64) -> Result<Vec<VoiceLogEntry>> {
        let tx = self.db.transaction()?;
        let mut entries = Vec::new();
        let mut keys = Vec::new();
        {
            let mut query = tx.prepare(
                "SELECT media,payload FROM entries
                 WHERE scope=? AND room=? AND post=0 AND media LIKE 'voice:%' AND length(payload)<=65536
                 ORDER BY media DESC LIMIT 400",
            )?;
            let mut rows = query.query(params![scope, room])?;
            while let Some(r) = rows.next()? {
                let key: String = r.get(0)?;
                if let Ok(entry) = serde_json::from_slice::<VoiceLogEntry>(r.get_ref(1)?.as_blob()?)
                {
                    keys.push(key);
                    entries.push(entry);
                }
            }
        }
        if !keys.is_empty() {
            let touched = tick();
            let mut update = tx.prepare(
                "UPDATE entries SET accessed=? WHERE scope=? AND room=? AND post=0 AND media=?",
            )?;
            for key in keys {
                update.execute(params![touched, scope, room, key])?;
            }
        }
        tx.commit()?;
        entries.reverse();
        Ok(entries)
    }
    fn delete_media(&self, scope: &str, id: Uuid) -> Result<()> {
        let key = id.to_string();
        self.db.execute(
            "DELETE FROM entries WHERE scope=? AND media=?",
            params![scope, key],
        )?;
        self.db.execute(
            "DELETE FROM media_dims WHERE scope=? AND media=?",
            params![scope, key],
        )?;
        Ok(())
    }
    fn save_dims(&self, scope: &str, id: Uuid, width: u32, height: u32) -> Result<()> {
        if self.limit == 0 || width == 0 || height == 0 {
            return Ok(());
        }
        self.db.execute(
            "INSERT OR REPLACE INTO media_dims(scope,media,width,height,accessed) VALUES(?,?,?,?,?)",
            params![scope, id.to_string(), width, height, tick()],
        )?;
        self.db.execute(
            "DELETE FROM media_dims WHERE rowid NOT IN (SELECT rowid FROM media_dims ORDER BY accessed DESC LIMIT 2048)",
            [],
        )?;
        Ok(())
    }
    fn load_dims(&self, scope: &str) -> Result<HashMap<Uuid, (u32, u32)>> {
        let mut query = self.db.prepare(
            "SELECT media,width,height FROM media_dims WHERE scope=? ORDER BY accessed DESC LIMIT 512",
        )?;
        let mut rows = query.query([scope])?;
        let mut dims = HashMap::new();
        while let Some(r) = rows.next()? {
            let media: String = r.get(0)?;
            let width: u32 = r.get(1)?;
            let height: u32 = r.get(2)?;
            if let Ok(id) = media.parse::<Uuid>()
                && width > 0
                && height > 0
            {
                dims.insert(id, (width, height));
            }
        }
        Ok(dims)
    }
    fn save_media(&mut self, scope: &str, c: &Card, path: &Path) -> Result<()> {
        let f = &c.file;
        let room = f.target.room().context("not a channel")?;
        ensure!(cacheable(c) && regular(path)? == f.size, "invalid source");
        if f.size + 65536 >= self.limit {
            return Ok(());
        }
        let mut input = std::fs::File::open(path)?;
        self.make_room(f.size + f.size / 500)?;
        let tx = self.db.transaction()?;
        tx.execute("INSERT OR REPLACE INTO entries(scope,room,media,expires,accessed,payload) VALUES(?,?,?,?,?,?)",
            params![scope,room,f.id.to_string(),c.expires,tick(),ZeroBlob(f.size as i32)])?;
        {
            let mut blob = tx.blob_open(
                DatabaseName::Main,
                "entries",
                "payload",
                tx.last_insert_rowid(),
                false,
            )?;
            verified_copy(&mut input, &mut blob, f)?;
        }
        tx.commit()?;
        Ok(())
    }
    fn media(&mut self, scope: &str, c: &Card) -> Result<Option<TempDir>> {
        let f = &c.file;
        ensure!(cacheable(c), "invalid media");
        let row:Option<i64>=self.db.query_row("SELECT rowid FROM entries WHERE scope=? AND room=? AND media=? AND expires>? AND length(payload)=?",
            params![scope,f.target.room(),f.id.to_string(),now(),f.size],|r|r.get(0)).optional()?;
        let Some(id) = row else { return Ok(None) };
        let temp = tempfile::tempdir()?;
        let mut output = std::fs::File::create_new(temp.path().join(&f.name))?;
        let copy = {
            let mut blob = self
                .db
                .blob_open(DatabaseName::Main, "entries", "payload", id, true)?;
            verified_copy(&mut blob, &mut output, f)
        };
        if copy.is_err() {
            self.delete_media(scope, f.id)?;
            return Ok(None);
        }
        self.db.execute(
            "UPDATE entries SET accessed=? WHERE rowid=?",
            params![tick(), id],
        )?;
        Ok(Some(temp))
    }
}

fn cacheable(c: &Card) -> bool {
    c.file.target.room().is_some()
        && c.file.route == Route::Upload
        && c.expires > now()
        && c.unavailable.is_none()
        && safe_name(&c.file.name)
        && crate::files::previewable(&c.file)
}
fn verified_copy(input: &mut impl Read, output: &mut impl Write, f: &Offer) -> Result<()> {
    let mut hash = hasher();
    let mut buf = [0u8; 32768];
    let mut n = f.size;
    while n > 0 {
        let step = n.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..step])?;
        hash.update(&buf[..step]);
        output.write_all(&buf[..step])?;
        n -= step as u64;
    }
    ensure!(matches_hash(hash, &f.sha256), "media changed");
    Ok(())
}

enum Job {
    Read(Uuid, String, i64, Option<i64>),
    Write(String, Vec<Message>),
    SaveVoice(String, i64, String, VoiceLogEntry),
    LoadVoice(String, i64),
    Restore(Uuid, String, Box<Card>),
    Save(String, Box<Card>, PathBuf, Option<Arc<TempDir>>),
    SaveDims(String, Uuid, u32, u32),
    LoadDims(String),
    Remove(String, Uuid),
    Prune(String, Vec<TextState>),
    Limit(u32, bool),
    Shutdown,
}
enum Reply {
    History(Uuid, Vec<Message>),
    Voice(String, i64, Vec<VoiceLogEntry>),
    Media(Uuid, Uuid, Option<TempDir>),
    Dims(String, HashMap<Uuid, (u32, u32)>),
    Stats(u64, bool),
    Failed,
}
struct Page {
    disk_started: Option<std::time::Instant>,
    token: Uuid,
    room: i64,
    before: Option<i64>,
    messages: Vec<Message>,
}
pub(crate) struct Cache {
    thread: Option<std::thread::JoinHandle<()>>,
    tx: mpsc::Sender<Job>,
    rx: mpsc::Receiver<Reply>,
    backlog: Arc<AtomicUsize>,
    pub used: u64,
    pub failed: bool,
    page: Option<Page>,
    pub(crate) approached: Option<(i64, i64)>,
    pub looking: HashMap<Uuid, Uuid>,
    ranges: Option<Vec<TextState>>,
    dims_scope: Option<String>,
    voice_loaded: HashSet<(String, i64)>,
    voice_seq: u32,
}
impl Drop for Cache {
    fn drop(&mut self) {
        // Drain already accepted writes when the desktop closes.
        self.send(Job::Shutdown);
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}
impl Cache {
    pub fn new(path: PathBuf, limit: u32) -> Self {
        let (tx, jobs) = mpsc::channel();
        let (replies, rx) = mpsc::channel();
        let backlog = Arc::new(AtomicUsize::new(0));
        let count = backlog.clone();
        // SQLite and file I/O stay off the UI and audio runtimes. Enqueue only
        // metadata, never a buffer containing a whole attachment.
        let thread = std::thread::Builder::new()
            .name("chat-cache".into())
            .spawn(move || {
                let mut db = Store::open(&path, limit).ok();
                let mut last_size = 0;
                if let Some(s) = db.as_ref() {
                    last_size = s.used().unwrap_or_default();
                    let _ = replies.send(Reply::Stats(last_size, false));
                } else {
                    let _ = replies.send(Reply::Failed);
                }
                while let Ok(job) = jobs.recv() {
                    count.fetch_sub(1, Ordering::Relaxed);
                    if db.is_none()
                        && let Job::Limit(mib, _) = &job
                    {
                        db = Store::open(&path, *mib).ok();
                    }
                    match job {
                        Job::Shutdown => break,
                        Job::Read(token, scope, room, before) => {
                            let page = db
                                .as_mut()
                                .and_then(|s| s.posts(&scope, room, before).ok())
                                .unwrap_or_default();
                            let _ = replies.send(Reply::History(token, page));
                        }
                        Job::Restore(token, scope, c) => {
                            let file = db.as_mut().and_then(|s| s.media(&scope, &c).ok()).flatten();
                            let _ = replies.send(Reply::Media(token, c.file.id, file));
                        }
                        Job::LoadVoice(scope, room) => {
                            let entries = db
                                .as_mut()
                                .and_then(|s| s.load_voice(&scope, room).ok())
                                .unwrap_or_default();
                            let _ = replies.send(Reply::Voice(scope, room, entries));
                        }
                        Job::LoadDims(scope) => {
                            let dims = db
                                .as_ref()
                                .and_then(|s| s.load_dims(&scope).ok())
                                .unwrap_or_default();
                            let _ = replies.send(Reply::Dims(scope, dims));
                        }
                        job => {
                            let Some(s) = db.as_mut() else { continue };
                            let config = matches!(job, Job::Limit(..));
                            let cleared = matches!(job, Job::Limit(_, true));
                            let result = match job {
                                Job::Write(scope, posts) => s.save_posts(&scope, &posts),
                                Job::SaveVoice(scope, room, key, entry) => {
                                    s.save_voice(&scope, room, &key, &entry)
                                }
                                Job::Save(scope, c, path, _guard) => {
                                    s.save_media(&scope, &c, &path)
                                }
                                Job::SaveDims(scope, id, w, h) => s.save_dims(&scope, id, w, h),
                                Job::Limit(mib, clear) => s.resize(mib, clear),
                                Job::Remove(scope, id) => s.delete_media(&scope, id),
                                Job::Prune(scope, states) => s.purge(&scope, &states),
                                _ => unreachable!(),
                            };
                            if result.is_err()
                                && (config
                                    || result
                                        .as_ref()
                                        .err()
                                        .is_some_and(|e| e.is::<rusqlite::Error>()))
                            {
                                let _ = replies.send(Reply::Failed);
                            } else if let Ok(bytes) = s.used()
                                && (bytes != last_size || config)
                            {
                                last_size = bytes;
                                let _ = replies.send(Reply::Stats(bytes, cleared));
                            }
                        }
                    }
                }
            });
        Self {
            tx,
            rx,
            backlog,
            used: 0,
            failed: thread.is_err(),
            thread: thread.ok(),
            page: None,
            approached: None,
            looking: HashMap::new(),
            ranges: None,
            dims_scope: None,
            voice_loaded: HashSet::new(),
            voice_seq: 0,
        }
    }
    fn send(&self, job: Job) -> bool {
        if !matches!(
            job,
            Job::Shutdown | Job::Limit(..) | Job::Remove(..) | Job::Prune(..)
        ) && self.backlog.load(Ordering::Relaxed) >= 128
        {
            return false;
        }
        self.backlog.fetch_add(1, Ordering::Relaxed);
        self.tx.send(job).is_ok()
    }
    pub fn reset_session(&mut self) {
        self.page = None;
        self.approached = None;
        self.looking.clear();
        self.ranges = None;
        self.dims_scope = None;
        self.voice_loaded.clear();
    }
    pub(crate) fn reading_page(&self) -> bool {
        self.page.is_some()
    }
    pub fn close_room(&mut self) {
        self.page = None;
        self.approached = None;
        self.looking.clear()
    }
    pub fn cancel_media(&mut self, id: Uuid) {
        self.looking.remove(&id);
    }
}
impl Workspace {
    pub(crate) fn cache_limit(&mut self, limit: u32, clear: bool) {
        let limit = if limit == 0 {
            0
        } else {
            limit.clamp(64, 32768)
        };
        self.profile.preferences.cache_mib = limit;
        self.persist();
        if clear {
            self.cache.voice_loaded.clear();
            self.voice_notices.clear();
            if let Some(state) = &self.snapshot {
                let text_rooms: HashSet<_> = state
                    .channels
                    .iter()
                    .filter(|c| c.channel.text_only)
                    .map(|c| c.channel.id)
                    .collect();
                self.messages.retain(|room, _| text_rooms.contains(room));
            }
        }
        self.cache.send(Job::Limit(limit, clear));
    }
    pub(crate) fn save_voice_entry(&mut self, room: i64, entry: VoiceLogEntry) {
        let Some(scope) = self.cache_scope() else {
            return;
        };
        self.cache.voice_seq = self.cache.voice_seq.wrapping_add(1);
        let key = format!("voice:{:020}:{:08}", tick(), self.cache.voice_seq);
        self.cache.send(Job::SaveVoice(scope, room, key, entry));
    }
    pub(crate) fn load_voice_cache(&mut self, room: i64) {
        let Some(scope) = self.cache_scope() else {
            return;
        };
        if self.cache.voice_loaded.insert((scope.clone(), room)) {
            self.cache.send(Job::LoadVoice(scope, room));
        }
    }
    fn cache_scope(&self) -> Option<String> {
        if self.profile.preferences.cache_mib == 0 || self.cache.failed {
            return None;
        }
        let pin = self.profile.pins.get(&self.profile.address)?;
        if pin.is_empty() {
            return None;
        }
        Some(self.file_scope())
    }
    pub(crate) fn prune_cache(&mut self, states: &[TextState]) {
        if let Some(scope) = self.cache_scope() {
            if self.cache.dims_scope.as_deref() != Some(scope.as_str()) {
                self.cache.dims_scope = Some(scope.clone());
                self.cache.send(Job::LoadDims(scope.clone()));
            }
            if self.cache.ranges.as_ref().is_none_or(|old| {
                old.len() != states.len()
                    || old.iter().zip(states).any(|(a, b)| {
                        a.channel != b.channel || a.oldest != b.oldest || b.latest < a.latest
                    })
            }) {
                self.cache.ranges = Some(states.to_vec());
                self.cache.send(Job::Prune(scope, states.to_vec()));
            }
        }
    }
    pub(crate) fn persist_media_dims(&self, id: Uuid, width: u32, height: u32) {
        if width > 0
            && height > 0
            && let Some(scope) = self.cache_scope()
        {
            self.cache.send(Job::SaveDims(scope, id, width, height));
        }
    }
    pub(crate) fn save_posts(&self, posts: &[Message]) {
        if !posts.is_empty()
            && let Some(scope) = self.cache_scope()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.unread.iter().any(|r| r.channel == posts[0].channel))
            && posts
                .iter()
                .all(|m| m.channel == posts[0].channel && m.id > 0)
        {
            self.cache.send(Job::Write(scope, posts.to_vec()));
        }
    }
    pub(crate) fn persist_media(&self, id: Uuid) {
        if let Some(scope) = self.cache_scope()
            && let Some(c) = self.files.cards.get(&id)
            && cacheable(c)
            && self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.previews_for(&c.file))
            && let Some(path) = self.files.local_media(id)
        {
            self.cache.send(Job::Save(
                scope,
                Box::new(c.clone()),
                path.clone(),
                self.files.temporary.get(&id).cloned(),
            ));
        }
    }
    pub(crate) fn forget_media(&mut self, id: Uuid) {
        self.cache.cancel_media(id);
        if let Some(scope) = self.cache_scope() {
            self.cache.send(Job::Remove(scope, id));
        }
    }
    pub(crate) fn lookup_media(&mut self, id: Uuid) -> bool {
        if self.cache.looking.contains_key(&id) {
            return true;
        }
        let token = Uuid::new_v4();
        if let Some(scope) = self.cache_scope()
            && let Some(c) = self.files.cards.get(&id)
            && cacheable(c)
            && self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.previews_for(&c.file))
            && self
                .cache
                .send(Job::Restore(token, scope, Box::new(c.clone())))
        {
            self.cache.looking.insert(id, token);
            return true;
        }
        false
    }
    pub(crate) fn load_history(&mut self, room: i64, before: Option<i64>) {
        if self.cache.page.is_some() {
            return;
        }
        let token = Uuid::new_v4();
        if self.tools().is_some_and(|t| t.sync_history)
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.unread.iter().any(|r| r.channel == room && r.latest > 0))
            && let Some(scope) = self.cache_scope()
            && self.cache.send(Job::Read(token, scope, room, before))
        {
            self.cache.page = Some(Page {
                disk_started: Some(std::time::Instant::now()),
                token,
                room,
                before,
                messages: Vec::new(),
            });
            if before.is_none() {
                self.text_loading = Some((room, token));
            }
        } else {
            self.request_page(room, before, Vec::new());
        }
    }
    fn request_page(&mut self, channel: i64, before: Option<i64>, messages: Vec<Message>) {
        use pigeon_protocol::Command;
        let command = if messages.is_empty() {
            Command::History { channel, before }
        } else {
            Command::SyncHistory {
                channel,
                before,
                known: messages.iter().map(Message::cache_tag).collect(),
            }
        };
        let id = self.queue_request(
            command,
            Some(if before.is_none() {
                FollowUp::OpenText
            } else {
                FollowUp::Quiet
            }),
        );
        if let Some(token) = id
            && (before.is_some() || !messages.is_empty())
        {
            self.cache.page = Some(Page {
                disk_started: None,
                token,
                room: channel,
                before,
                messages,
            });
        }
        if before.is_none() {
            self.text_loading = id.map(|id| (channel, id));
            if id.is_none() {
                self.text_error = Some(crate::i18n::tr("当前无法发送请求").into());
            }
        }
    }
    pub(crate) fn release_page(&mut self, request: Uuid) {
        if self.cache.page.as_ref().is_some_and(|p| p.token == request) {
            self.cache.page = None
        }
    }
    pub(crate) fn merge_history(
        &mut self,
        request: Uuid,
        channel: i64,
        before: Option<i64>,
        reused: &[i64],
        messages: &mut Vec<Message>,
    ) -> bool {
        if !self
            .cache
            .page
            .as_ref()
            .is_some_and(|p| p.token == request && p.room == channel && p.before == before)
        {
            return false;
        }
        let page = self.cache.page.take().unwrap();
        if self.text_room() != Some(channel) {
            return false;
        }
        let n = messages.len();
        messages.extend(page.messages.into_iter().filter(|m| reused.contains(&m.id)));
        if messages.len() != n + reused.len() {
            self.request_page(channel, before, Vec::new());
            return false;
        }
        messages.sort_by_key(|m| m.id);
        true
    }
    pub(crate) fn poll_cache(&mut self) -> bool {
        let mut changed = false;
        while let Ok(reply) = self.cache.rx.try_recv() {
            changed = true;
            match reply {
                Reply::Stats(bytes, cleared) => {
                    self.cache.used = bytes;
                    self.cache.failed = false;
                    if cleared {
                        self.inform(crate::i18n::tr("本地聊天缓存已清空").into());
                    }
                }
                Reply::Failed => self.cache.failed = true,
                Reply::History(token, posts) => {
                    if self.cache.page.as_ref().is_some_and(|p| p.token == token) {
                        let page = self.cache.page.take().unwrap();
                        if self.text_room() == Some(page.room) {
                            self.request_page(page.room, page.before, posts);
                        }
                    }
                }
                Reply::Voice(scope, room, entries) => {
                    if self.file_scope() == scope {
                        let mut pending_notices = Vec::new();
                        {
                            let log = self.messages.entry(room).or_default();
                            let existing_client_ids: HashSet<Uuid> =
                                log.values().map(|m| m.client_id).collect();
                            let mut next_cached_msg_id = log
                                .keys()
                                .copied()
                                .filter(|&id| id > 0 && id < 1_000_000)
                                .max()
                                .unwrap_or(0);
                            for entry in entries {
                                match entry {
                                    VoiceLogEntry::Message(mut msg) => {
                                        if msg.channel == room
                                            && !existing_client_ids.contains(&msg.client_id)
                                        {
                                            next_cached_msg_id += 1;
                                            msg.id = next_cached_msg_id;
                                            log.insert(msg.id, *msg);
                                        }
                                    }
                                    VoiceLogEntry::Notice { member, joined, at } => {
                                        let kind = if joined {
                                            VoiceNoticeKind::JoinedChannel
                                        } else {
                                            VoiceNoticeKind::LeftChannel
                                        };
                                        let duplicate = self.voice_notices.iter().any(|n| {
                                            n.channel == room
                                                && n.member == member
                                                && n.kind == kind
                                                && n.at == at
                                        });
                                        if !duplicate {
                                            pending_notices.push((member, kind, at));
                                        }
                                    }
                                }
                            }
                        }
                        if !pending_notices.is_empty() {
                            let mut cached_notices: Vec<VoiceNotice> = pending_notices
                                .into_iter()
                                .map(|(member, kind, at)| VoiceNotice {
                                    id: self.allocate_voice_notice_id(),
                                    channel: room,
                                    member,
                                    kind,
                                    at,
                                })
                                .collect();
                            cached_notices.append(&mut self.voice_notices);
                            self.voice_notices = cached_notices;
                            if self.voice_notices.len() > 600 {
                                let drop_count = self.voice_notices.len() - 600;
                                self.voice_notices.drain(..drop_count);
                            }
                        }
                        if self.private_active.is_none() && self.selected == Some(room) {
                            self.jump_to_bottom();
                        }
                    }
                }
                Reply::Media(token, id, dir) => {
                    if self.cache.looking.get(&id) == Some(&token) {
                        self.cache.looking.remove(&id);
                        self.restore_preview(id, dir);
                    }
                }
                Reply::Dims(scope, dims) => {
                    if self.file_scope() == scope {
                        for (id, (w, h)) in dims {
                            self.files.cache_dims(id, w, h);
                        }
                    }
                }
            }
        }
        // A large write or a slow disk must not delay the channel subscription.
        if self
            .cache
            .page
            .as_ref()
            .and_then(|p| p.disk_started)
            .is_some_and(|at| at.elapsed() > std::time::Duration::from_millis(350))
        {
            let page = self.cache.page.take().unwrap();
            if self.text_room() == Some(page.room) {
                self.request_page(page.room, page.before, Vec::new());
            }
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(id: i64) -> Message {
        Message {
            id,
            client_id: Uuid::new_v4(),
            channel: 5,
            sender: "test".into(),
            name: "Alice".into(),
            text: format!("post {id}"),
            sent_at: now(),
            recalled: false,
            recalled_by_admin: false,
            state: Default::default(),
            reply: None,
        }
    }

    #[test]
    fn cache_survives_restart_and_limits_history_to_authorized_scope() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.db");
        {
            let cache = Cache::new(path.clone(), 2048);
            assert!(cache.send(Job::Write("server:a".into(), (1..=32).map(post).collect())));
        }
        let mut store = Store::open(&path, 2048)?;
        assert!(store.posts("server:b", 5, None)?.is_empty());
        assert!(store.posts("server:a", 6, None)?.is_empty());
        let page = store.posts("server:a", 5, None)?;
        assert_eq!(page.len(), HISTORY_PAGE);
        assert_eq!(page[0].text, "post 32");
        assert_eq!(store.posts("server:a", 5, Some(13))?.len(), 12);
        store.purge(
            "server:a",
            &[TextState {
                channel: 5,
                oldest: 20,
                latest: 24,
                unread: 0,
            }],
        )?;
        assert_eq!(store.posts("server:a", 5, None)?.len(), 5);
        store.purge("server:a", &[])?;
        assert!(store.posts("server:a", 5, None)?.is_empty());

        // Voice channel messages & enter/leave notices survive text-channel purge,
        // reload in chronological order, and share the same cache budget & clear action.
        let mut voice_msg = post(1);
        voice_msg.channel = 2;
        voice_msg.text = "voice hello".into();
        store.save_voice(
            "server:a",
            2,
            "voice:00000000000000000001:00000001",
            &VoiceLogEntry::Notice {
                member: "Alice".into(),
                joined: true,
                at: 100,
            },
        )?;
        store.save_voice(
            "server:a",
            2,
            "voice:00000000000000000002:00000002",
            &VoiceLogEntry::Message(Box::new(voice_msg.clone())),
        )?;
        store.save_voice(
            "server:a",
            2,
            "voice:00000000000000000003:00000003",
            &VoiceLogEntry::Notice {
                member: "Alice".into(),
                joined: false,
                at: 105,
            },
        )?;
        store.purge("server:a", &[])?;
        let voice_entries = store.load_voice("server:a", 2)?;
        assert_eq!(voice_entries.len(), 3);
        assert!(matches!(
            &voice_entries[0],
            VoiceLogEntry::Notice {
                member,
                joined: true,
                at: 100
            } if member == "Alice"
        ));
        assert!(matches!(
            &voice_entries[1],
            VoiceLogEntry::Message(m) if m.text == "voice hello"
        ));
        assert!(matches!(
            &voice_entries[2],
            VoiceLogEntry::Notice {
                member,
                joined: false,
                at: 105
            } if member == "Alice"
        ));
        store.resize(2048, true)?;
        assert!(store.load_voice("server:a", 2)?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn cache_media_is_verified_and_evicted_by_access_time() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.db");
        let src = dir.path().join("test.png");
        // The storage layer does not decode the payload.
        std::fs::write(&src, vec![5u8; 400_000])?;
        let f =
            pigeon_client::transfer::describe(&src, Target::Room(5), Route::Upload, String::new())
                .await?;
        let mut store = Store::open(&path, 2)?;
        let a = Card {
            sender: "alice".into(),
            author: "Alice".into(),
            file: f,
            created: now(),
            expires: now() + 3600,
            unavailable: None,
        };
        let mut b = a.clone();
        b.file.id = Uuid::new_v4();
        let mut c = a.clone();
        c.file.id = Uuid::new_v4();
        for card in [&a, &b, &c] {
            store.save_media("alpha", card, &src)?;
        }
        assert!(store.media("beta", &a)?.is_none());
        assert!(store.media("alpha", &a)?.is_some());
        store.resize(1, false)?;
        assert!(store.used()? <= MIB);
        assert!(store.media("alpha", &b)?.is_none());
        assert!(store.media("alpha", &a)?.is_some());
        store.db.execute(
            "UPDATE entries SET payload=zeroblob(length(payload)) WHERE media=?",
            [a.file.id.to_string()],
        )?;
        assert!(store.media("alpha", &a)?.is_none());
        let mut private = a.clone();
        private.file.target = Target::User("bob".into());
        assert!(store.save_media("alpha", &private, &src).is_err());
        store.resize(0, false)?;
        assert!(store.media("alpha", &c)?.is_none());
        Ok(())
    }
}
