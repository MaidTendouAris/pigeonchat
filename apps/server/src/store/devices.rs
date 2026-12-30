use super::*;
use pigeon_protocol::bot::{Binding, Policy};
impl Store {
    pub(crate) fn bot_policy(&self) -> Result<Policy> {
        let raw: Option<String> = self
            .db
            .query_row("SELECT value FROM meta WHERE key='bot_policy'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(raw
            .map(|v| serde_json::from_str(&v))
            .transpose()?
            .unwrap_or_default())
    }
    pub(crate) fn set_bot_policy(&self, actor: &str, p: &Policy) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO meta(key,value) VALUES ('bot_policy',?1)",
            [serde_json::to_string(p)?],
        )?;
        self.note(actor, "bot_policy", "community")
    }
    pub(crate) fn bot_devices(&self) -> Result<std::collections::HashMap<String, Binding>> {
        let mut q = self.db.prepare("SELECT owner,binding FROM bot_devices")?;
        let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|r| {
            let (k, v) = r?;
            Ok((k, serde_json::from_str(&v)?))
        })
        .collect()
    }
    pub(crate) fn save_device(&self, owner: &str, b: Option<&Binding>) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if let Some(b) = b {
            let key = &b.device.fingerprint;
            ensure!(!self.known(key)?, "不能使用已注册的真人密钥");
            tx.execute("INSERT INTO users(id,key,name,role) VALUES (?1,X'',?2,0) ON CONFLICT(id) DO UPDATE SET name=excluded.name",params![b.id,b.grant.name])?;
            tx.execute("INSERT INTO bot_devices(owner,device,binding) VALUES(?1,?2,?3) ON CONFLICT(owner) DO UPDATE SET device=excluded.device,binding=excluded.binding",params![owner,key,serde_json::to_string(b)?])?;
            audit(
                &tx,
                owner,
                if b.paused { "bot_pause" } else { "bot_grant" },
                &b.id,
            )?;
        } else {
            tx.execute("DELETE FROM bot_devices WHERE owner=?1", [owner])?;
            audit(&tx, owner, "bot_unlink", "device")?;
        }
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn bot_audit(&self, owner: &str, id: &str) -> Result<Vec<String>> {
        let mut q=self.db.prepare("SELECT at,action FROM audit WHERE actor IN(?1,?2) AND action LIKE 'bot_%' ORDER BY id DESC LIMIT 8")?;
        Ok(q.query_map(params![owner, id], |r| {
            Ok(format!(
                "{} {}",
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn save_mentions(&self, post: i64, targets: &[String]) -> Result<()> {
        for t in targets {
            self.db.execute(
                "INSERT OR IGNORE INTO mentions VALUES(?1,?2)",
                params![post, t],
            )?;
        }
        Ok(())
    }
    pub(crate) fn mentioned(&self, post: i64, id: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM mentions WHERE post=?1 AND target=?2)",
            params![post, id],
            |r| r.get(0),
        )?)
    }
    pub(crate) fn post_id(&self, actor: &str, id: Uuid) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT id FROM messages WHERE sender=?1 AND client_id=?2",
                params![actor, id.to_string()],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub(crate) fn bot_page(
        &self,
        channel: i64,
        before: Option<i64>,
        message: Option<i64>,
        target: Option<&str>,
    ) -> Result<(Vec<Message>, bool)> {
        let cutoff = self.cutoff(self.chat_policy()?);
        let mut q=self.db.prepare("SELECT id,client_id,sender,name,text,sent_at,recalled,recalled_by_admin,reply_json,state_json,channel FROM messages WHERE channel=?1 AND id<?2 AND sent_at>=?3 AND text IS NOT NULL AND NOT recalled AND (?4 IS NULL OR id=?4) AND (?5 IS NULL OR EXISTS (SELECT 1 FROM mentions WHERE post=messages.id AND target=?5)) ORDER BY id DESC LIMIT 21")?;
        let mut rows = q.query(params![
            channel,
            before.unwrap_or(i64::MAX),
            cutoff,
            message,
            target
        ])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(super::interaction::read_post(row)?)
        }
        let more = items.len() > 20;
        items.truncate(20);
        items.reverse();
        Ok((items, more))
    }
}
