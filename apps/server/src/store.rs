mod devices;
mod interaction;
use crate::password::ServerPassword;
use anyhow::{Context, Result, bail, ensure};
use pigeon_protocol::{
    Access, Avatar, Ban, Channel, ChannelId, ChannelLifetime, ChatPolicy, HISTORY_PAGE, Message,
    MessageReply, Role,
};
use pigeon_protocol::{AccessSettings, MAX_INVITE_MINUTES, MAX_INVITES};
use ring::rand::SecureRandom;
use ring::{digest, rand};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Debug)]
pub(crate) struct InvalidInvite;
impl std::fmt::Display for InvalidInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("邀请码无效、已使用或已过期")
    }
}
impl std::error::Error for InvalidInvite {}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub name: String,
    pub history_days: u16,
    pub security: crate::Security,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: "PigeonChat 社区".into(),
            history_days: 7,
            security: Default::default(),
        }
    }
}

impl Settings {
    pub fn load(directory: &Path) -> Result<Self> {
        let path = directory.join("server.json");
        let settings: Self = match fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).context("Could not parse server.json")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let defaults = Self::default();
                fs::write(path, serde_json::to_vec_pretty(&defaults)?)?;
                defaults
            }
            Err(e) => return Err(e.into()),
        };
        ensure!(
            (1..=80).contains(&settings.name.trim().chars().count()),
            "The server name must contain 1 to 80 characters"
        );
        settings.security.validate()?;
        Ok(settings)
    }
}

pub struct Store {
    db: Connection,
    history_days: u16,
}

#[derive(Clone)]
pub struct StoredMember {
    pub role: Role,
    pub muted: bool,
    pub description: String,
    pub avatar: Option<Avatar>,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl Store {
    pub fn open(path: &Path, history_days: u16) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             PRAGMA secure_delete=ON;
             PRAGMA busy_timeout=300;
             PRAGMA journal_size_limit=16777216;
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS users(
                 id TEXT PRIMARY KEY, key BLOB NOT NULL, name TEXT NOT NULL,
                 role INTEGER NOT NULL, muted INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS user_profiles(
                 id TEXT PRIMARY KEY REFERENCES users(id), description TEXT NOT NULL DEFAULT '', avatar TEXT
             );
             CREATE TABLE IF NOT EXISTS channels(
                 id INTEGER PRIMARY KEY AUTOINCREMENT, parent INTEGER REFERENCES channels(id),
                 name TEXT NOT NULL, topic TEXT NOT NULL, capacity INTEGER NOT NULL,
                 access TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS channel_details(
                 id INTEGER PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE,
                 lifetime TEXT NOT NULL, description TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS channel_passwords(
                 id INTEGER PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE,
                 verifier BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS channel_layout(
                 id INTEGER PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE,
                 position INTEGER NOT NULL, category INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS channel_voice(
                 id INTEGER PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE,
                 kbps INTEGER NOT NULL CHECK(kbps BETWEEN 8 AND 128)
             );
             CREATE TABLE IF NOT EXISTS text_channels(
                 id INTEGER PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS read_text(
                 member TEXT NOT NULL REFERENCES users(id),
                 channel INTEGER NOT NULL REFERENCES text_channels(id) ON DELETE CASCADE,
                 through INTEGER NOT NULL, PRIMARY KEY(member,channel)
             );
             CREATE INDEX IF NOT EXISTS read_text_cursor ON read_text(through);
             CREATE TABLE IF NOT EXISTS messages(
                 id INTEGER PRIMARY KEY AUTOINCREMENT, sender TEXT NOT NULL, client_id TEXT NOT NULL,
                 channel INTEGER NOT NULL, name TEXT NOT NULL, text TEXT, sent_at INTEGER NOT NULL,
                 UNIQUE(sender, client_id)
             );
             CREATE INDEX IF NOT EXISTS messages_room ON messages(channel, id);
             CREATE INDEX IF NOT EXISTS messages_expiry ON messages(sent_at);
             CREATE TABLE IF NOT EXISTS mailbox(
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 recipient TEXT NOT NULL REFERENCES users(id),
                 sender TEXT NOT NULL REFERENCES users(id),
                 name TEXT NOT NULL, text TEXT NOT NULL, client_id TEXT NOT NULL,
                 sent_at INTEGER NOT NULL, opened INTEGER NOT NULL DEFAULT 0,
                 UNIQUE(sender, client_id)
             );
             CREATE INDEX IF NOT EXISTS mailbox_recipient ON mailbox(recipient, sent_at);
             CREATE TABLE IF NOT EXISTS bans(
                 id TEXT PRIMARY KEY, name TEXT NOT NULL, reason TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS bot_devices(owner TEXT PRIMARY KEY REFERENCES users(id),device TEXT UNIQUE NOT NULL,binding TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS mentions(post INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,target TEXT NOT NULL,PRIMARY KEY(post,target));
             CREATE INDEX IF NOT EXISTS mentions_target ON mentions(target,post);
             CREATE TABLE IF NOT EXISTS audit(
                 id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL,
                 actor TEXT NOT NULL, action TEXT NOT NULL, target TEXT NOT NULL
             );
             BEGIN IMMEDIATE;
             INSERT INTO channels SELECT 1, NULL, '大厅', '欢迎来到社区', 0, '{}'
                 WHERE NOT EXISTS(SELECT 1 FROM meta WHERE key='seeded');
             INSERT INTO channel_layout SELECT 1, 0, 0
                 WHERE NOT EXISTS(SELECT 1 FROM meta WHERE key='seeded');
             INSERT INTO text_channels SELECT 1
                 WHERE NOT EXISTS(SELECT 1 FROM meta WHERE key='seeded');
             INSERT INTO channels SELECT 2, NULL, '语音频道', '自由语音频道', 0, '{}'
                 WHERE NOT EXISTS(SELECT 1 FROM meta WHERE key='seeded');
             INSERT INTO channel_layout SELECT 2, 1, 0
                 WHERE NOT EXISTS(SELECT 1 FROM meta WHERE key='seeded');
             INSERT OR IGNORE INTO meta VALUES('seeded', X'01');
             COMMIT;",
        )?;
        // Older installations predate the bounded offline directory.
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('users') WHERE name='last_seen')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            db.execute(
                "ALTER TABLE users ADD COLUMN last_seen INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        db.execute(
            "CREATE INDEX IF NOT EXISTS recent_members ON users(last_seen DESC,id)",
            [],
        )?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS invitations(
                digest BLOB PRIMARY KEY, expires INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS invitation_expiry ON invitations(expires);
            CREATE TABLE IF NOT EXISTS invited_members(
                id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS guest_expiry(
            id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE, since INTEGER NOT NULL);
            CREATE TRIGGER IF NOT EXISTS guest_return AFTER UPDATE OF last_seen ON users
            WHEN new.last_seen>0 BEGIN DELETE FROM guest_expiry WHERE id=new.id; END;",
        )?;
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('invitations') WHERE name='suffix')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            db.execute(
                "ALTER TABLE invitations ADD COLUMN suffix TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        db.execute(
            "INSERT OR IGNORE INTO meta(key,value) SELECT 'redeemed',COUNT(*) FROM invited_members",
            [],
        )?;
        for (column, ddl) in [
            (
                "state_json",
                "ALTER TABLE messages ADD COLUMN state_json TEXT NOT NULL DEFAULT '{}'",
            ),
            (
                "recalled",
                "ALTER TABLE messages ADD COLUMN recalled INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "recalled_by_admin",
                "ALTER TABLE messages ADD COLUMN recalled_by_admin INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "reply_id",
                "ALTER TABLE messages ADD COLUMN reply_id INTEGER",
            ),
            (
                "reply_json",
                "ALTER TABLE messages ADD COLUMN reply_json TEXT",
            ),
        ] {
            if !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('messages') WHERE name=?1)",
                [column],
                |r| r.get::<_, bool>(0),
            )? {
                db.execute(ddl, [])?;
            }
        }
        db.execute(
            "CREATE INDEX IF NOT EXISTS messages_reply ON messages(channel, reply_id)",
            [],
        )?;
        // Ensure existing pre-upgrade servers also have at least one permanent text channel as entry.
        let text_count: i64 =
            db.query_row("SELECT COUNT(*) FROM text_channels", [], |row| row.get(0))?;
        if text_count == 0 {
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO channels(parent,name,topic,capacity,access) VALUES(NULL,'大厅','欢迎来到社区',0,'{}')",
                [],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO channel_layout(id,position,category) VALUES(?1,-1,0)",
                [id],
            )?;
            tx.execute("INSERT INTO text_channels VALUES(?1)", [id])?;
            tx.commit()?;
        }
        // Apply the seed only once, including when an administrator later deletes default voice channel 2.
        let store = Self { db, history_days };
        store.prune()?;
        Ok(store)
    }

    pub fn bootstrap(&self) -> Result<Option<String>> {
        let exists: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'owner_token')
                 OR EXISTS(SELECT 1 FROM users WHERE role = 3)",
            [],
            |row| row.get(0),
        )?;
        if exists {
            return Ok(None);
        }
        self.reset_owner_token().map(Some)
    }

    pub fn reset_owner_token(&self) -> Result<String> {
        let mut secret = [0; 24];
        rand::SecureRandom::fill(&rand::SystemRandom::new(), &mut secret)
            .map_err(|_| anyhow::anyhow!("Could not generate the one-time owner token"))?;
        let token = hex::encode(secret);
        let hash = digest::digest(&digest::SHA256, token.as_bytes());
        let changed = self.db.execute(
            "INSERT OR REPLACE INTO meta(key,value)
             SELECT 'owner_token', ?1 WHERE NOT EXISTS(SELECT 1 FROM users WHERE role = 3)",
            [hash.as_ref()],
        )?;
        ensure!(changed == 1, "Server ownership has already been claimed");
        Ok(token)
    }

    pub fn claim(&self, actor: &str, token: &str) -> Result<()> {
        ensure!(token.len() == 48, "服主令牌无效或已使用");
        let tx = self.db.unchecked_transaction()?;
        let hash = digest::digest(&digest::SHA256, token.as_bytes());
        let changed = tx.execute(
            "DELETE FROM meta WHERE key='owner_token' AND value=?1",
            [hash.as_ref()],
        )?;
        ensure!(changed == 1, "服主令牌无效或已使用");
        tx.execute("UPDATE users SET role=3 WHERE id=?1", [actor])?;
        audit(&tx, actor, "claim_owner", actor)?;
        tx.commit()?;
        Ok(())
    }

    pub fn channels(&self) -> Result<Vec<Channel>> {
        let mut query = self.db.prepare(
            "SELECT channels.id,parent,name,topic,capacity,access,lifetime,description,
                    COALESCE(position,channels.id),COALESCE(category,0),text_channels.id IS NOT NULL,
                    channel_voice.kbps
             FROM channels LEFT JOIN channel_details USING(id)
                           LEFT JOIN channel_voice USING(id)
                           LEFT JOIN channel_layout USING(id) LEFT JOIN text_channels USING(id) ORDER BY channels.id",
        )?;
        let rows = query.query_map([], |row| {
            Ok((
                Channel {
                    id: row.get(0)?,
                    parent: row.get(1)?,
                    name: row.get(2)?,
                    topic: row.get(3)?,
                    capacity: row.get(4)?,
                    access: Access::default(),
                    lifetime: ChannelLifetime::default(),
                    description: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    position: row.get(8)?,
                    category: row.get(9)?,
                    text_only: row.get(10)?,
                    voice_kbps: row.get(11)?,
                },
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })?;
        rows.map(|row| {
            let (mut channel, access, lifetime) = row?;
            if !channel.text_only && !channel.category {
                channel
                    .voice_kbps
                    .get_or_insert(pigeon_protocol::DEFAULT_VOICE_KBPS);
            }
            channel.access = serde_json::from_str(&access)?;
            if let Some(lifetime) = lifetime {
                channel.lifetime = serde_json::from_str(&lifetime)?;
            }
            Ok(channel)
        })
        .collect()
    }

    pub fn save_channel(
        &self,
        actor: &str,
        channel: &Channel,
        new: bool,
        password: Option<&ServerPassword>,
    ) -> Result<ChannelId> {
        let tx = self.db.unchecked_transaction()?;
        let json = serde_json::to_string(&channel.access)?;
        let id = if new {
            tx.execute(
                "INSERT INTO channels(parent,name,topic,capacity,access) VALUES(?1,?2,?3,?4,?5)",
                params![
                    channel.parent,
                    channel.name,
                    channel.topic,
                    channel.capacity,
                    json
                ],
            )?;
            tx.last_insert_rowid()
        } else {
            tx.execute(
                "UPDATE channels SET parent=?1,name=?2,topic=?3,capacity=?4,access=?5 WHERE id=?6",
                params![
                    channel.parent,
                    channel.name,
                    channel.topic,
                    channel.capacity,
                    json,
                    channel.id
                ],
            )?;
            channel.id
        };
        tx.execute(
            "INSERT INTO channel_details(id,lifetime,description) VALUES(?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET lifetime=excluded.lifetime,description=excluded.description",
            params![id, serde_json::to_string(&channel.lifetime)?, channel.description],
        )?;
        tx.execute(
            "INSERT INTO channel_layout(id,position,category) VALUES(?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET position=excluded.position,category=excluded.category",
            params![id, channel.position, channel.category],
        )?;
        if let Some(rate) = channel.voice_kbps {
            tx.execute(
                "INSERT INTO channel_voice(id,kbps) VALUES(?1,?2)
                 ON CONFLICT(id) DO UPDATE SET kbps=excluded.kbps",
                params![id, rate],
            )?;
        } else {
            tx.execute("DELETE FROM channel_voice WHERE id=?1", [id])?;
        }
        if channel.text_only {
            tx.execute("INSERT OR IGNORE INTO text_channels VALUES(?1)", [id])?;
        } else if !new && tx.execute("DELETE FROM text_channels WHERE id=?1", [id])? != 0 {
            // Guard the conversion in the same write transaction as the channel edit.
            // Returning an error rolls back the membership and read cursor changes.
            ensure!(
                !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE channel=?1)",
                    [id],
                    |row| row.get::<_, bool>(0)
                )?,
                "有历史消息的文字频道不能转换类型"
            );
            let has_vault:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='attachments')",
                [], |row|row.get(0)
            )?;
            if has_vault {
                let has_files:bool=tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM attachments WHERE json_extract(card, '$.file.target.Room')=?1)",
                    [id],|row|row.get(0)
                )?;
                ensure!(!has_files, "有附件的文字频道不能转换类型");
            }
        }
        if let Some(password) = password {
            tx.execute(
                "INSERT INTO channel_passwords VALUES(?1,?2)
                ON CONFLICT(id) DO UPDATE SET verifier=excluded.verifier",
                params![id, password.record()],
            )?;
        } else {
            tx.execute("DELETE FROM channel_passwords WHERE id=?1", [id])?;
        }
        audit(
            &tx,
            actor,
            if new {
                "create_channel"
            } else {
                "edit_channel"
            },
            &id.to_string(),
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn order_channels(
        &self,
        actor: &str,
        channel: ChannelId,
        siblings: &[ChannelId],
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        for (position, id) in siblings.iter().enumerate() {
            tx.execute(
                "INSERT INTO channel_layout(id,position) VALUES(?1,?2)
                 ON CONFLICT(id) DO UPDATE SET position=excluded.position",
                params![id, position as i64],
            )?;
        }
        audit(&tx, actor, "order_channel", &channel.to_string())?;
        tx.commit()?;
        Ok(())
    }

    pub fn place_channel(
        &self,
        actor: &str,
        channel: ChannelId,
        parent: Option<ChannelId>,
        old_siblings: Option<&[ChannelId]>,
        new_siblings: &[ChannelId],
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "UPDATE channels SET parent=?1 WHERE id=?2",
            params![parent, channel],
        )?;
        if let Some(old) = old_siblings {
            for (position, id) in old.iter().enumerate() {
                tx.execute(
                    "INSERT INTO channel_layout(id,position) VALUES(?1,?2)
                     ON CONFLICT(id) DO UPDATE SET position=excluded.position",
                    params![id, position as i64],
                )?;
            }
        }
        for (position, id) in new_siblings.iter().enumerate() {
            tx.execute(
                "INSERT INTO channel_layout(id,position) VALUES(?1,?2)
                 ON CONFLICT(id) DO UPDATE SET position=excluded.position",
                params![id, position as i64],
            )?;
        }
        audit(&tx, actor, "order_channel", &channel.to_string())?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_channel_branch(&self, actor: &str, ids: &[ChannelId]) -> Result<()> {
        self.delete_channels(ids, actor, "delete_channel")
    }

    pub fn expire_channels(&self, channels: &[ChannelId]) -> Result<()> {
        self.delete_channels(channels, "server", "expire_channel")
    }

    fn delete_channels(&self, channels: &[ChannelId], actor: &str, action: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        // A batch can contain both a parent and its descendants.
        tx.pragma_update(None, "defer_foreign_keys", true)?;
        for id in channels {
            tx.execute("DELETE FROM channels WHERE id=?1", [id])?;
            tx.execute("DELETE FROM messages WHERE channel=?1", [id])?;
            audit(&tx, actor, action, &id.to_string())?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn channel_passwords(
        &self,
    ) -> Result<std::collections::HashMap<ChannelId, ServerPassword>> {
        let mut query = self
            .db
            .prepare("SELECT id,verifier FROM channel_passwords")?;
        query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .map(|row| {
                let (id, record) = row?;
                Ok((id, ServerPassword::from_record(record)?))
            })
            .collect()
    }

    pub fn announcement(&self) -> Result<String> {
        Ok(self
            .db
            .query_row(
                "SELECT value FROM meta WHERE key='announcement'",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_announcement(&self, actor: &str, text: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta VALUES('announcement',?1)",
            [text],
        )?;
        audit(&tx, actor, "set_announcement", "server")?;
        tx.commit()?;
        Ok(())
    }

    pub fn access(&self) -> Result<AccessSettings> {
        let value: Option<String> = self
            .db
            .query_row("SELECT value FROM meta WHERE key='access_v1'", [], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(value
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or_default())
    }

    pub fn save_access(&self, actor: &str, settings: AccessSettings) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let json = serde_json::to_string(&settings)?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key,value) VALUES('access_v1',?1)",
            [&json],
        )?;
        audit(&tx, actor, "access_changed", &json)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn create_invites(
        &self,
        actor: &str,
        count: u16,
        valid_minutes: u32,
    ) -> Result<(Vec<String>, i64)> {
        ensure!(
            (1..=MAX_INVITES).contains(&count),
            "每批可生成 1–500 个邀请码"
        );
        ensure!(
            (1..=MAX_INVITE_MINUTES).contains(&valid_minutes),
            "有效期须为 1 分钟至 365 天"
        );
        let now = now();
        let expires = now + i64::from(valid_minutes) * 60;
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM invitations WHERE expires<=?1", [now])?;
        let live: u32 = tx.query_row("SELECT COUNT(*) FROM invitations", [], |r| r.get(0))?;
        ensure!(
            live + u32::from(count) <= 50_000,
            "未使用的邀请码数量已达上限"
        );
        let mut codes = Vec::with_capacity(usize::from(count));
        let rng = rand::SystemRandom::new();
        let mut insert =
            tx.prepare("INSERT INTO invitations(digest,expires,suffix) VALUES(?1,?2,?3)")?;
        for _ in 0..count {
            let code = random_invite(&rng)?;
            insert.execute(params![
                digest::digest(&digest::SHA256, code.as_bytes()).as_ref(),
                expires,
                &code[12..]
            ])?;
            codes.push(code);
        }
        drop(insert);
        audit(&tx, actor, "invites_created", &format!("{count}/{expires}"))?;
        tx.commit()?;
        Ok((codes, expires))
    }

    pub fn max_sessions(&self) -> Result<u32> {
        let limit = self
            .db
            .query_row("SELECT value FROM meta WHERE key='max_sessions'", [], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or(pigeon_protocol::DEFAULT_MAX_SESSIONS);
        ensure!(
            (1..=pigeon_protocol::MAX_SESSIONS).contains(&limit),
            "Invalid session limit in the server database"
        );
        Ok(limit)
    }

    pub fn set_max_sessions(&self, actor: &str, limit: u32) -> Result<()> {
        ensure!(
            (1..=pigeon_protocol::MAX_SESSIONS).contains(&limit),
            "服务器人数上限须为 1–2147483647"
        );
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key,value) VALUES('max_sessions',?1)",
            [limit],
        )?;
        audit(&tx, actor, "set_max_sessions", &limit.to_string())?;
        tx.commit()?;
        Ok(())
    }

    pub fn server_password(&self) -> Result<Option<ServerPassword>> {
        self.db
            .query_row(
                "SELECT value FROM meta WHERE key='server_password'",
                [],
                |row| row.get(0),
            )
            .optional()?
            .map(ServerPassword::from_record)
            .transpose()
    }

    pub fn set_server_password(
        &self,
        actor: &str,
        password: Option<&ServerPassword>,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if let Some(password) = password {
            tx.execute(
                "INSERT INTO meta(key,value) VALUES('server_password',?1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [password.record()],
            )?;
        } else {
            tx.execute("DELETE FROM meta WHERE key='server_password'", [])?;
        }
        audit(&tx, actor, "set_server_password", "server")?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn recent_members(&self) -> Result<Vec<pigeon_protocol::OfflineMember>> {
        let cutoff = now() - pigeon_protocol::LAST_SEEN_MAX_SECS;
        let mut q = self.db.prepare(
            "SELECT id,name,last_seen,role,muted FROM users WHERE id NOT LIKE 'bot:%' AND NOT EXISTS(SELECT 1 FROM bans WHERE bans.id=users.id)
            ORDER BY last_seen DESC,id LIMIT 192",
        )?;
        Ok(q.query_map([], |row| {
            let seen: i64 = row.get(2)?;
            let role_level: i64 = row.get(3)?;
            Ok(pigeon_protocol::OfflineMember {
                id: row.get(0)?,
                name: row.get(1)?,
                last_seen: (seen > 0 && seen >= cutoff).then_some(seen),
                role: Role::from_level(role_level).unwrap_or(Role::Guest),
                server_muted: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn member_summary(&self, id: &str) -> Result<Option<(String, Role, bool)>> {
        let row = self
            .db
            .query_row(
                "SELECT name,role,muted FROM users
                 WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM bans WHERE bans.id=users.id)",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(name, level, muted)| Ok((name, Role::from_level(level)?, muted)))
            .transpose()
    }

    pub fn touch_last_seen(&self, id: &str) -> Result<()> {
        self.db.execute(
            "UPDATE users SET last_seen=?1 WHERE id=?2",
            params![now(), id],
        )?;
        Ok(())
    }

    pub fn touch_last_seen_many<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let timestamp = now();
        {
            let mut stmt = tx.prepare("UPDATE users SET last_seen=?1 WHERE id=?2")?;
            for id in ids {
                stmt.execute(params![timestamp, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn known(&self, id: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn enter(&self, id: &str, key: &[u8], name: &str) -> Result<StoredMember> {
        self.admit_identity(id, key, name, None, self.access()?.invite_only, || Ok(()))
    }

    pub(crate) fn admit_identity(
        &self,
        id: &str,
        key: &[u8],
        name: &str,
        invite: Option<&str>,
        invite_only: bool,
        register: impl FnOnce() -> Result<()>,
    ) -> Result<StoredMember> {
        // Take the writer reservation before checking membership. Another
        // connection may be updating the file ledger or pruning old records.
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let banned = self
            .db
            .query_row("SELECT reason FROM bans WHERE id=?1", [id], |row| {
                row.get::<_, String>(0)
            })
            .optional()?;
        if let Some(reason) = banned {
            bail!("此身份已被封禁。{reason}");
        }
        let first = !self.known(id)?;
        let mut redeemed = false;
        if first {
            if let Some(code) = invite.map(str::trim).filter(|c| !c.is_empty()) {
                ensure!(
                    code.len() == 16 && code.bytes().all(|b| b.is_ascii_alphanumeric()),
                    InvalidInvite
                );
                let hash = digest::digest(&digest::SHA256, code.as_bytes());
                ensure!(
                    tx.execute(
                        "DELETE FROM invitations WHERE digest=?1 AND expires>?2",
                        params![hash.as_ref(), now()]
                    )? == 1,
                    InvalidInvite
                );
                tx.execute("UPDATE meta SET value=value+1 WHERE key='redeemed'", [])?;
                redeemed = true;
            } else {
                ensure!(!invite_only, "本服务器仅限邀请加入，请输入邀请码");
            }
            register()?;
        }
        tx.execute(
            "INSERT INTO users(id,key,name,role,last_seen) VALUES(?1,?2,?3,0,?4)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name,last_seen=excluded.last_seen",
            params![id, key, name, now()],
        )?;
        let (role, muted, description, avatar) = self.db.query_row(
            "SELECT role,muted,COALESCE(description,''),avatar FROM users
             LEFT JOIN user_profiles USING(id) WHERE id=?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        let avatar = avatar
            .map(|encoded| serde_json::from_str(&encoded))
            .transpose()?;
        let role = Role::from_level(role)?;
        if redeemed {
            tx.execute("INSERT INTO invited_members(id) VALUES(?1)", [id])?;
            audit(&tx, id, "invite_redeemed", "")?;
        }
        tx.commit()?;
        Ok(StoredMember {
            role,
            muted,
            description,
            avatar,
        })
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<()> {
        self.db
            .execute("UPDATE users SET name=?1 WHERE id=?2", params![name, id])?;
        Ok(())
    }

    pub fn describe(&self, id: &str, description: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO user_profiles(id,description) VALUES(?1,?2)
             ON CONFLICT(id) DO UPDATE SET description=excluded.description",
            params![id, description],
        )?;
        Ok(())
    }

    pub fn set_avatar(&self, id: &str, avatar: Option<&Avatar>) -> Result<()> {
        let encoded = avatar.map(serde_json::to_string).transpose()?;
        self.db.execute(
            "INSERT INTO user_profiles(id,avatar) VALUES(?1,?2)
             ON CONFLICT(id) DO UPDATE SET avatar=excluded.avatar",
            params![id, encoded],
        )?;
        Ok(())
    }

    pub fn set_role(&self, actor: &str, target: &str, role: Role) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "UPDATE users SET role=?1 WHERE id=?2",
            params![role as u8, target],
        )?;
        audit(&tx, actor, "set_role", target)?;
        tx.commit()?;
        Ok(())
    }

    pub fn mute(&self, actor: &str, target: &str, muted: bool) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "UPDATE users SET muted=?1 WHERE id=?2",
            params![muted, target],
        )?;
        audit(&tx, actor, if muted { "mute" } else { "unmute" }, target)?;
        tx.commit()?;
        Ok(())
    }

    pub fn ban(&self, actor: &str, target: &str, name: &str, reason: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO bans(id,name,reason) VALUES(?1,?2,?3)",
            params![target, name, reason],
        )?;
        audit(&tx, actor, "ban", target)?;
        tx.commit()?;
        Ok(())
    }

    pub fn unban(&self, actor: &str, role: Role, target: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let target_role = tx
            .query_row("SELECT role FROM users WHERE id=?1", [target], |row| {
                row.get::<_, i64>(0)
            })
            .optional()?;
        if let Some(target_role) = target_role {
            ensure!(
                Role::from_level(target_role)? < role,
                "不能管理同级或更高角色"
            );
        }
        ensure!(
            tx.execute("DELETE FROM bans WHERE id=?1", [target])? == 1,
            "封禁记录不存在"
        );
        audit(&tx, actor, "unban", target)?;
        tx.commit()?;
        Ok(())
    }

    pub fn bans(&self) -> Result<Vec<Ban>> {
        let mut query = self
            .db
            .prepare("SELECT id,name,reason FROM bans ORDER BY name,id LIMIT 128")?;
        Ok(query
            .query_map([], |row| {
                Ok(Ban {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    reason: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn mail_days(&self) -> u16 {
        self.history_days.min(7)
    }

    fn mail_cutoff(&self) -> i64 {
        now() - i64::from(self.mail_days()) * 86_400
    }

    pub(crate) fn mailbox(&self, member: &str) -> Result<Vec<pigeon_protocol::Letter>> {
        if self.mail_days() == 0 {
            return Ok(Vec::new());
        }
        let mut query = self.db.prepare(
            "SELECT id,sender,name,text,sent_at,opened FROM mailbox
             WHERE recipient=?1 AND sent_at>=?2 ORDER BY id DESC LIMIT 32",
        )?;
        Ok(query
            .query_map(params![member, self.mail_cutoff()], |row| {
                Ok(pigeon_protocol::Letter {
                    id: row.get(0)?,
                    sender: row.get(1)?,
                    name: row.get(2)?,
                    text: row.get(3)?,
                    sent_at: row.get(4)?,
                    read: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn send_mail(
        &self,
        sender: &str,
        name: &str,
        recipient: &str,
        text: &str,
        request: Uuid,
    ) -> Result<()> {
        ensure!(self.mail_days() > 0, "服务器已关闭留言");
        let (count, from_sender): (usize, usize) = self.db.query_row(
            "SELECT COUNT(*),COUNT(*) FILTER(WHERE sender=?1) FROM mailbox
             WHERE recipient=?2 AND sent_at>=?3",
            params![sender, recipient, self.mail_cutoff()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        ensure!(
            count < 32 && from_sender < 5,
            "收件箱已满或已达单人留言上限"
        );
        self.db.execute(
            "INSERT OR IGNORE INTO mailbox(sender,name,recipient,text,client_id,sent_at)
            VALUES(?1,?2,?3,?4,?5,?6)",
            params![sender, name, recipient, text, request.to_string(), now()],
        )?;
        Ok(())
    }

    pub(crate) fn change_mail(&self, actor: &str, id: i64, delete: bool) -> Result<()> {
        let sql = if delete {
            "DELETE FROM mailbox WHERE recipient=?1 AND id=?2"
        } else {
            "UPDATE mailbox SET opened=1 WHERE recipient=?1 AND id=?2"
        };
        ensure!(
            self.db.execute(sql, params![actor, id])? == 1,
            "找不到这条留言"
        );
        Ok(())
    }

    pub fn note(&self, actor: &str, action: &str, target: &str) -> Result<()> {
        audit(&self.db, actor, action, target)
    }

    pub(crate) fn retention(&self) -> u16 {
        self.history_days
    }
    pub(crate) fn chat_policy(&self) -> Result<ChatPolicy> {
        let bytes: Option<Vec<u8>> = self
            .db
            .query_row("SELECT value FROM meta WHERE key='chat_policy'", [], |r| {
                r.get(0)
            })
            .optional()?;
        let mut policy: ChatPolicy = bytes
            .map(|b| serde_json::from_slice(&b))
            .transpose()?
            .unwrap_or_default();
        policy
            .validate()
            .map_err(|_| anyhow::anyhow!("Invalid chat policy in the server database"))?;
        policy.days = policy.days.min(self.history_days.max(1));
        Ok(policy)
    }
    pub(crate) fn configure_chat(&self, actor: &str, p: ChatPolicy) -> Result<()> {
        p.validate()?;
        ensure!(
            self.history_days == 0 || p.days <= self.history_days,
            "保留天数超出服务器上限"
        );
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta VALUES('chat_policy',?1)",
            [serde_json::to_vec(&p)?],
        )?;
        audit(&tx, actor, "chat_policy", &p.revision.to_string())?;
        self.trim(p)?;
        // The row cap is enforced on insert. Re-scan all channels only on policy changes.
        self.db.execute("DELETE FROM messages WHERE id IN (SELECT id FROM
            (SELECT id,row_number() OVER (PARTITION BY channel ORDER BY id DESC) AS n FROM messages WHERE channel IN (SELECT id FROM text_channels)) WHERE n>?1)",[p.per_channel])?;
        self.trim_cursors()?;
        tx.commit()?;
        Ok(())
    }
    fn trim(&self, p: ChatPolicy) -> Result<()> {
        // Unclassified v1 messages are never exposed as text channel history.
        self.db.execute(
            "DELETE FROM messages WHERE text IS NULL OR sent_at<?1",
            [self.cutoff(p)],
        )?;
        Ok(())
    }

    fn trim_cursors(&self) -> Result<()> {
        self.db.execute(
            "DELETE FROM read_text WHERE through NOT IN (SELECT id FROM messages)",
            [],
        )?;
        Ok(())
    }
    fn cutoff(&self, p: ChatPolicy) -> i64 {
        if self.history_days == 0 {
            now() + 1
        } else {
            now() - i64::from(self.history_days.min(p.days)) * 86400
        }
    }
    pub(crate) fn text_index(&self) -> Result<super::community::TextIndex> {
        let mut index = super::community::TextIndex::new();
        let mut query=self.db.prepare("SELECT channel,id,sent_at FROM messages WHERE channel IN (SELECT id FROM text_channels) ORDER BY id")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            index
                .entry(row.get(0)?)
                .or_default()
                .push_back((row.get(1)?, row.get(2)?));
        }
        Ok(index)
    }
    pub(crate) fn reads(&self, member: &str) -> Result<std::collections::HashMap<i64, i64>> {
        let mut stmt = self
            .db
            .prepare("SELECT channel,through FROM read_text WHERE member=?1")?;
        Ok(stmt
            .query_map([member], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn mark_read(&self, member: &str, channel: i64, through: i64) -> Result<()> {
        self.db.execute("INSERT INTO read_text VALUES(?1,?2,?3) ON CONFLICT(member,channel) DO UPDATE SET through=max(through,excluded.through)",params![member,channel,through])?;
        Ok(())
    }

    pub(crate) fn say(
        &self,
        sender: &str,
        name: &str,
        id: Uuid,
        channel: ChannelId,
        text: &str,
        reply_to: Option<i64>,
    ) -> Result<Option<Message>> {
        let timestamp = now();
        let policy = self.chat_policy()?;
        ensure!(
            policy.text
                && self.history_days > 0
                && self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM text_channels WHERE id=?1)",
                    [channel],
                    |r| r.get::<_, bool>(0)
                )?,
            "仅文字频道可保存消息"
        );
        let cutoff = self.cutoff(policy);
        let tx = self.db.unchecked_transaction()?;
        let (reply, reply_json) = if let Some(target_id) = reply_to {
            let target: Option<(String, String, String, bool)> = tx
                .query_row(
                    "SELECT sender, name, text, recalled FROM messages
                     WHERE id=?1 AND channel=?2 AND text IS NOT NULL AND sent_at>=?3",
                    params![target_id, channel, cutoff],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((orig_sender, orig_name, orig_text, orig_recalled)) = target else {
                bail!("引用的消息不存在或已过期");
            };
            ensure!(!orig_recalled, "引用的消息已撤回");
            let reply = MessageReply {
                id: target_id,
                sender: orig_sender,
                name: orig_name,
                excerpt: truncate_excerpt(&orig_text, 120),
                recalled: false,
            };
            let encoded = serde_json::to_string(&reply)?;
            (Some(reply), Some(encoded))
        } else {
            (None, None)
        };
        let changed = tx.execute(
            "INSERT OR IGNORE INTO messages(sender,client_id,channel,name,text,sent_at,reply_id,reply_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                sender,
                id.to_string(),
                channel,
                name,
                text,
                timestamp,
                reply_to,
                reply_json
            ],
        )?;
        let sequence = tx.last_insert_rowid();
        if changed == 1 {
            tx.execute("DELETE FROM messages WHERE channel=?1 AND id<=(SELECT id FROM messages WHERE channel=?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",params![channel,policy.per_channel])?;
        }
        tx.commit()?;
        Ok((changed == 1).then(|| Message {
            id: sequence,
            client_id: id,
            channel,
            sender: sender.into(),
            name: name.into(),
            text: text.into(),
            sent_at: timestamp,
            recalled: false,
            recalled_by_admin: false,
            state: Default::default(),
            reply,
        }))
    }

    pub(crate) fn message_meta(
        &self,
        channel: ChannelId,
        message_id: i64,
    ) -> Result<Option<(String, Role, bool)>> {
        let policy = self.chat_policy()?;
        if self.history_days == 0 || !policy.text {
            return Ok(None);
        }
        let cutoff = self.cutoff(policy);
        let row: Option<(String, i64, bool)> = self
            .db
            .query_row(
                "SELECT m.sender, COALESCE(u.role, 0), m.recalled
                 FROM messages m
                 LEFT JOIN users u ON u.id = m.sender
                 WHERE m.id=?1 AND m.channel=?2 AND m.text IS NOT NULL AND m.sent_at>=?3",
                params![message_id, channel, cutoff],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        match row {
            Some((sender, role_level, recalled)) => {
                Ok(Some((sender, Role::from_level(role_level)?, recalled)))
            }
            None => Ok(None),
        }
    }

    pub(crate) fn recall_message(
        &self,
        actor: &str,
        channel: ChannelId,
        message_id: i64,
        by_admin: bool,
    ) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE messages SET text='', state_json='{}', recalled=1, recalled_by_admin=?1
             WHERE id=?2 AND channel=?3 AND text IS NOT NULL AND recalled=0",
            params![by_admin, message_id, channel],
        )?;
        if changed == 1 {
            let mut stmt = tx.prepare(
                "SELECT id, reply_json FROM messages WHERE channel=?1 AND reply_id=?2 AND reply_json IS NOT NULL",
            )?;
            let referencing: Vec<(i64, String)> = stmt
                .query_map(params![channel, message_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            drop(stmt);
            for (row_id, raw) in referencing {
                if let Ok(mut reply) = serde_json::from_str::<MessageReply>(&raw) {
                    reply.excerpt.clear();
                    reply.recalled = true;
                    let updated = serde_json::to_string(&reply)?;
                    tx.execute(
                        "UPDATE messages SET reply_json=?1 WHERE id=?2",
                        params![updated, row_id],
                    )?;
                }
            }
            audit(
                &tx,
                actor,
                "recall_message",
                &format!("{channel}:{message_id}"),
            )?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    pub(crate) fn reader(&self) -> Result<Self> {
        let path = self.db.path().context("无法打开历史记录")?;
        Ok(Self {
            db: Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?,
            history_days: self.history_days,
        })
    }

    pub fn history(&self, channel: ChannelId, before: Option<i64>) -> Result<(Vec<Message>, bool)> {
        self.search(channel, before, "")
    }

    pub fn search(
        &self,
        channel: ChannelId,
        before: Option<i64>,
        text: &str,
    ) -> Result<(Vec<Message>, bool)> {
        let policy = self.chat_policy()?;
        if self.history_days == 0 || !policy.text || (!text.is_empty() && !policy.search) {
            return Ok((Vec::new(), false));
        }
        self.find_posts(
            &[channel],
            before,
            text,
            pigeon_protocol::SearchScope::Channel,
            None,
        )
    }
    pub(crate) fn maintenance_store(path: &Path, history_days: u16) -> Result<Self> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA busy_timeout=500;
                          PRAGMA secure_delete=ON; PRAGMA journal_size_limit=16777216;",
        )?;
        Ok(Self { db, history_days })
    }

    pub(crate) fn revision(&self) -> u64 {
        self.db.total_changes()
    }

    pub(crate) fn trim_security(&self, config: &crate::Security) -> Result<()> {
        self.db
            .execute("DELETE FROM invitations WHERE expires<=?1", [now()])?;
        if config.audit_rows != 0 {
            self.db.execute("DELETE FROM audit WHERE id IN (
                SELECT id FROM audit WHERE id < (SELECT id FROM audit ORDER BY id DESC LIMIT 1 OFFSET ?1)
                ORDER BY id LIMIT 4096)", [config.audit_rows - 1])?;
        }
        if config.guest_days == 0 {
            self.db.execute("DELETE FROM guest_expiry", [])?;
            return Ok(());
        }
        // The public last_seen value expires at seven days. Only start an
        // opt-in, private grace period after that point, including legacy rows.
        self.db.execute(
            "INSERT OR IGNORE INTO guest_expiry(id,since)
            SELECT id,?1 FROM users WHERE last_seen=0 AND role=0 AND muted=0
            AND id NOT IN (SELECT id FROM guest_expiry) LIMIT 4096",
            [now()],
        )?;
        // A failed/unavailable attachment service must not make data disappear.
        if !self.db.query_row(
            "SELECT count(*)=2 FROM sqlite_schema WHERE type='table'
            AND name IN ('attachments', 'file_cursor')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        self.db.execute(
            "DELETE FROM users WHERE id IN (
            SELECT u.id FROM users u JOIN guest_expiry e ON e.id=u.id
            WHERE e.since < ?1 AND u.last_seen=0 AND u.role=0 AND u.muted=0
            AND NOT EXISTS (SELECT 1 FROM invited_members WHERE id=u.id)
            AND NOT EXISTS (SELECT 1 FROM bans WHERE id=u.id)
            AND NOT EXISTS (SELECT 1 FROM user_profiles WHERE id=u.id)
            AND NOT EXISTS (SELECT 1 FROM read_text WHERE member=u.id)
            AND NOT EXISTS (SELECT 1 FROM file_cursor WHERE member=u.id)
            AND NOT EXISTS (SELECT 1 FROM mailbox WHERE sender=u.id OR recipient=u.id)
            AND NOT EXISTS (SELECT 1 FROM messages WHERE sender=u.id)
            AND NOT EXISTS (SELECT 1 FROM attachments WHERE instr(card,u.id)>0)
            LIMIT 256)",
            [now() - i64::from(config.guest_days) * 86400],
        )?;
        Ok(())
    }

    pub fn prune(&self) -> Result<()> {
        self.db.execute(
            "DELETE FROM mailbox WHERE sent_at<?1 OR ?2=0",
            params![self.mail_cutoff(), self.mail_days()],
        )?;
        self.db.execute(
            "UPDATE users SET last_seen=0 WHERE last_seen>0 AND last_seen<?1",
            [now() - pigeon_protocol::LAST_SEEN_MAX_SECS],
        )?;
        self.trim(self.chat_policy()?)?;
        self.trim_cursors()
    }

    pub fn backup(source: &Path, destination: &Path) -> Result<()> {
        ensure!(source.is_file(), "Server database not found");
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(destination)
            .context("The backup destination must be a new file")?;
        let result =
            Connection::open_with_flags(source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .and_then(|db| db.backup(rusqlite::DatabaseName::Main, destination, None));
        if let Err(error) = result {
            let _ = fs::remove_file(destination);
            return Err(error.into());
        }
        let copy = Connection::open(destination)?;
        if copy.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='bot_devices')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            // A restored backup cannot resurrect an unbound remote credential.
            copy.execute("DELETE FROM bot_devices", [])?;
        }
        Ok(())
    }
}

fn truncate_excerpt(text: &str, max_chars: usize) -> String {
    let single_line: String = text
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = single_line.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn random_invite(rng: &rand::SystemRandom) -> Result<String> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    loop {
        let mut bytes = [0u8; 32];
        rng.fill(&mut bytes)
            .map_err(|_| anyhow::anyhow!("无法生成邀请码"))?;
        // 248 is an exact multiple of 62. Reject the tail instead of biasing characters.
        let code: String = bytes
            .into_iter()
            .filter(|&b| b < 248)
            .take(16)
            .map(|b| ALPHABET[b as usize % 62] as char)
            .collect();
        if code.len() == 16
            && code.bytes().any(|b| b.is_ascii_uppercase())
            && code.bytes().any(|b| b.is_ascii_lowercase())
            && code.bytes().any(|b| b.is_ascii_digit())
        {
            return Ok(code);
        }
    }
}

fn audit(db: &Connection, actor: &str, action: &str, target: &str) -> Result<()> {
    db.execute(
        "INSERT INTO audit(at,actor,action,target) VALUES (?1,?2,?3,?4)",
        params![now(), actor, action, target],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pigeon_protocol::{DEFAULT_TEXT, DEFAULT_VOICE};

    #[test]
    fn channel_conversion_keeps_history_and_attachments_intact() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("community.sqlite3");
        let db = Store::open(&path, 7)?;
        let mut room = db.channels()?.into_iter().find(|c| c.text_only).unwrap();
        room.name = "conversion".into();
        room.id = db.save_channel("owner", &room, true, None)?;
        let id = room.id;
        room.text_only = false;
        room.voice_kbps = Some(24);
        db.db
            .execute_batch("CREATE TABLE attachments(card TEXT NOT NULL);")?;
        let target = pigeon_protocol::files::Target::Room(id);
        let card = serde_json::json!({"file":{"target":target}});
        db.db
            .execute("INSERT INTO attachments VALUES(?1)", [card.to_string()])?;
        assert!(
            db.save_channel("owner", &room, false, None)
                .unwrap_err()
                .to_string()
                .contains("附件")
        );
        assert!(
            db.channels()?
                .iter()
                .any(|c| c.id == id && c.text_only && c.voice_kbps.is_none())
        );
        db.db.execute("DELETE FROM attachments", [])?;
        db.say(
            "owner",
            "owner",
            uuid::Uuid::new_v4(),
            id,
            "keep this",
            None,
        )?;
        assert!(
            db.save_channel("owner", &room, false, None)
                .unwrap_err()
                .to_string()
                .contains("历史消息")
        );
        drop(db);
        let reopened = Store::open(&path, 7)?;
        assert!(
            reopened
                .channels()?
                .iter()
                .any(|c| c.id == id && c.text_only)
        );
        assert_eq!(reopened.history(id, None)?.0[0].text, "keep this");
        Ok(())
    }

    #[test]
    fn housekeeping_keeps_referenced_guests_and_recent_audit() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("community.sqlite3");
        let s = Store::open(&path, 7)?;
        s.db.execute_batch(
            "CREATE TABLE attachments(card TEXT);
            CREATE TABLE file_cursor(member TEXT);
            INSERT INTO attachments VALUES('with_file');
            INSERT INTO file_cursor VALUES('reader');",
        )?;
        for id in [
            "old",
            "returned",
            "banned",
            "reader",
            "profile",
            "with_file",
            "member",
        ] {
            s.enter(id, &[0; 32], id)?;
        }
        s.describe("profile", "Keep me")?;
        s.set_role("owner", "member", Role::Member)?;
        s.ban("owner", "banned", "banned", "reason")?;
        s.db.execute("UPDATE users SET last_seen=0", [])?;
        let settings = crate::Security {
            guest_days: 5,
            audit_rows: 1_000,
            ..Default::default()
        };
        let worker = Store::maintenance_store(&path, 7)?;
        worker.trim_security(&settings)?;
        assert!(s.known("old")?);
        s.db.execute("UPDATE guest_expiry SET since=1", [])?;
        s.enter("returned", &[0; 32], "returned")?;
        s.db.execute_batch(
            "WITH RECURSIVE rows(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM rows WHERE n<1010)
           INSERT INTO audit(at,actor,action,target) SELECT n,'owner','test','' FROM rows;",
        )?;
        worker.trim_security(&settings)?;
        assert_eq!(
            s.db.query_row("SELECT count(*) FROM audit", [], |r| r.get::<_, u32>(0))?,
            1000
        );
        assert!(!s.known("old")?);
        for id in [
            "returned",
            "banned",
            "reader",
            "profile",
            "with_file",
            "member",
        ] {
            assert!(s.known(id)?, "{id}");
        }
        Ok(())
    }

    #[test]
    fn security_settings_upgrade_and_validation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("server.json");
        fs::write(&path, r#"{"name":"old","history_days":2}"#)?;
        let s = Settings::load(root.path())?;
        assert!(s.security.file_tcp && !s.security.proxied());
        for value in [
            r#"{"handshakes":0}"#,
            r#"{"retry":"typo"}"#,
            r#"{"trusted_proxies":["0.0.0.0"]}"#,
            r#"{"egress_kbps":0}"#,
            r#"{"max_sessions":100}"#,
        ] {
            fs::write(&path, format!(r#"{{"security":{value}}}"#))?;
            assert!(Settings::load(root.path()).is_err());
        }
        Ok(())
    }

    #[test]
    fn chat_policy_bounds_and_retention() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("chat.sqlite3"), 7)?;
        assert_eq!(db.chat_policy()?, ChatPolicy::default());
        db.db.execute("INSERT INTO text_channels VALUES (2)", [])?;
        db.enter("a", &[1; 32], "Alice")?;
        let mut policy = ChatPolicy {
            text: true,
            days: 7,
            per_channel: 3,
            ..Default::default()
        };
        db.configure_chat("a", policy)?;
        for i in 0..5 {
            db.say("a", "Alice", Uuid::new_v4(), 2, &i.to_string(), None)?;
        }
        let log = db.history(2, None)?.0;
        assert_eq!(log.len(), 3);
        assert_eq!(log[0].text, "2");
        db.mark_read("a", 2, log[0].id)?;
        for invalid in [
            ChatPolicy {
                per_channel: 0,
                ..policy
            },
            ChatPolicy { days: 91, ..policy },
            ChatPolicy { days: 8, ..policy },
            ChatPolicy {
                characters: 2001,
                ..policy
            },
            ChatPolicy {
                burst: 31,
                ..policy
            },
            ChatPolicy {
                out_kbps: 31,
                ..policy
            },
        ] {
            assert!(db.configure_chat("a", invalid).is_err());
            assert_eq!(db.chat_policy()?, policy);
        }
        policy.per_channel = 1;
        db.configure_chat("a", policy)?;
        assert!(db.reads("a")?.is_empty());
        assert_eq!(db.history(2, None)?.0[0].text, "4");
        db.db
            .execute("UPDATE messages SET sent_at=?1", [now() - 8 * 86400])?;
        assert!(db.history(2, None)?.0.is_empty());
        db.prune()?;
        assert!(db.text_index()?.is_empty());
        Ok(())
    }

    #[test]
    fn mailbox_retention_quota_and_history_search_pages() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("mail-test.sqlite3");
        let db = Store::open(&path, 30)?;
        db.enter("a", &[1; 32], "Alice")?;
        db.enter("b", &[2; 32], "Bob")?;
        assert_eq!(db.mail_days(), 7);
        for _ in 0..5 {
            db.send_mail("a", "Alice", "b", "hi", Uuid::new_v4())?;
        }
        assert!(
            db.send_mail("a", "Alice", "b", "hi", Uuid::new_v4())
                .is_err()
        );
        assert!(db.mailbox("a")?.is_empty());
        db.db
            .execute("UPDATE mailbox SET sent_at=0 WHERE id=1", [])?;
        assert_eq!(db.mailbox("b")?.len(), 4);
        db.send_mail("a", "Alice", "b", "ok", Uuid::new_v4())?;
        db.configure_chat(
            "a",
            ChatPolicy {
                text: true,
                search: true,
                ..Default::default()
            },
        )?;
        assert!(
            db.say("a", "Alice", Uuid::new_v4(), DEFAULT_VOICE, "voice", None)
                .is_err()
        );
        for _ in 0..=HISTORY_PAGE {
            db.say("a", "Alice", Uuid::new_v4(), DEFAULT_TEXT, "abc", None)?;
        }
        let (page, more) = db.search(DEFAULT_TEXT, None, "aLiCe")?;
        assert!(more);
        assert_eq!(page.len(), HISTORY_PAGE);
        let (last, more) = db.search(DEFAULT_TEXT, Some(page[0].id), "abc")?;
        assert!(!more);
        assert_eq!(last.len(), 1);
        assert!(last[0].id < page[0].id);
        drop(db);
        let db = Store::open(&path, 0)?;
        assert!(db.mailbox("b")?.is_empty());
        assert!(
            db.send_mail("a", "Alice", "b", "hi", Uuid::new_v4())
                .is_err()
        );
        assert!(db.search(DEFAULT_TEXT, None, "abc")?.0.is_empty());
        drop(db);
        let db = Store::open(&path, 30)?;
        assert!(db.mailbox("b")?.is_empty());
        assert!(db.history(DEFAULT_TEXT, None)?.0.is_empty());
        Ok(())
    }

    #[test]
    fn fresh_store_seeds_one_text_and_one_voice_channel() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("seed-test.sqlite3");
        let db = Store::open(&path, 7)?;
        let channels = db.channels()?;
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].id, DEFAULT_TEXT);
        assert!(channels[0].text_only);
        assert!(!channels[0].category);
        assert_eq!(channels[1].id, DEFAULT_VOICE);
        assert!(!channels[1].text_only);
        assert!(!channels[1].category);
        Ok(())
    }

    #[test]
    fn last_seen_tracks_activity_and_expires_after_seven_days() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("last-seen.sqlite3");
        let db = Store::open(&path, 7)?;
        db.enter("fresh", &[1; 32], "Fresh")?;
        db.enter("old", &[2; 32], "Old")?;
        let now_ts = now();
        let expired_ts = now_ts - pigeon_protocol::LAST_SEEN_MAX_SECS - 120;
        let recent_ts = now_ts - 300;
        db.db
            .execute("UPDATE users SET last_seen=?1 WHERE id='old'", [expired_ts])?;
        db.db.execute(
            "UPDATE users SET last_seen=?1 WHERE id='fresh'",
            [recent_ts],
        )?;

        let members = db.recent_members()?;
        let fresh = members.iter().find(|m| m.id == "fresh").unwrap();
        let old = members.iter().find(|m| m.id == "old").unwrap();
        assert_eq!(fresh.last_seen, Some(recent_ts));
        assert_eq!(old.last_seen, None);

        // Pruning clears expired last_seen timestamps without deleting user rows.
        db.prune()?;
        let raw_old: i64 =
            db.db
                .query_row("SELECT last_seen FROM users WHERE id='old'", [], |r| {
                    r.get(0)
                })?;
        assert_eq!(raw_old, 0);

        // Touching updates last_seen to current timestamp.
        db.touch_last_seen("old")?;
        let refreshed = db.recent_members()?;
        let old_after = refreshed.iter().find(|m| m.id == "old").unwrap();
        assert!(old_after.last_seen.is_some_and(|ts| ts >= now_ts));
        Ok(())
    }
}
