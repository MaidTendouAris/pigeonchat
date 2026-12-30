use super::*;
use pigeon_protocol::{
    Invitation, InviteInventory, MessageChange, MessageState, REACTIONS, SearchScope, ServerProfile,
};
impl Store {
    pub(crate) fn profile(&self, name: String) -> Result<ServerProfile> {
        let saved: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT value FROM meta WHERE key='server_profile'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(match saved {
            Some(raw) => serde_json::from_slice(&raw)?,
            None => ServerProfile {
                name,
                ..Default::default()
            },
        })
    }
    pub(crate) fn save_profile(&self, actor: &str, profile: &ServerProfile) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key,value) VALUES('server_profile',?1)",
            [serde_json::to_vec(profile)?],
        )?;
        audit(&tx, actor, "server_profile", "")?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn invites(&self, before: Option<i64>) -> Result<InviteInventory> {
        let now = now();
        let available = self.db.query_row(
            "SELECT count(*) FROM invitations WHERE expires>?1",
            [now],
            |r| r.get(0),
        )?;
        let redeemed =
            self.db
                .query_row("SELECT value FROM meta WHERE key='redeemed'", [], |r| {
                    r.get(0)
                })?;
        let mut stmt=self.db.prepare("SELECT rowid,hex(digest),suffix,expires FROM invitations WHERE expires>?1 AND rowid<?2 ORDER BY rowid DESC LIMIT 26")?;
        let mut rows = stmt.query(params![now, before.unwrap_or(i64::MAX)])?;
        let mut items = Vec::new();
        let mut last = None;
        let mut next = None;
        while let Some(row) = rows.next()? {
            if items.len() == 25 {
                next = last;
                break;
            }
            last = Some(row.get(0)?);
            items.push(Invitation {
                id: row.get(1)?,
                suffix: row.get(2)?,
                expires: row.get(3)?,
            });
        }
        Ok(InviteInventory {
            available,
            redeemed,
            items,
            next,
        })
    }
    pub(crate) fn revoke_invite(&self, actor: &str, id: &str) -> Result<()> {
        ensure!(id.len() == 64, "无效的邀请码编号");
        let tx = self.db.unchecked_transaction()?;
        ensure!(
            tx.execute(
                "DELETE FROM invitations WHERE digest=?1 AND expires>?2",
                params![hex::decode(id)?, now()]
            )? == 1,
            "邀请码已使用、失效或撤销"
        );
        audit(&tx, actor, "revoke_invite", &id[..8])?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn find_posts(
        &self,
        channels: &[ChannelId],
        before: Option<i64>,
        text: &str,
        scope: SearchScope,
        member: Option<(&str, &str)>,
    ) -> Result<(Vec<Message>, bool)> {
        let policy = self.chat_policy()?;
        let pins = scope == SearchScope::Pins;
        let mentions = scope == SearchScope::Mentions;
        let mut stmt=self.db.prepare(
        "SELECT id,client_id,sender,name,text,sent_at,recalled,recalled_by_admin,reply_json,state_json,channel FROM messages
        WHERE channel IN (SELECT value FROM json_each(?1)) AND channel IN (SELECT id FROM text_channels) AND id<?2 AND text IS NOT NULL AND sent_at>=?3
        AND (?4='' OR (recalled=0 AND (instr(lower(text),lower(?4))>0 OR instr(lower(name),lower(?4))>0)))
        AND (NOT ?5 OR json_extract(state_json,'$.pinned')=1)
        AND (NOT ?6 OR instr(text,'@'||?7)>0 OR instr(text,'＠'||?7)>0)
        ORDER BY id DESC")?;
        let mut rows = stmt.query(params![
            serde_json::to_string(channels)?,
            before.unwrap_or(i64::MAX),
            self.cutoff(policy),
            text,
            pins,
            mentions,
            member.map(|p| p.0)
        ])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let message = read_post(row)?;
            if mentions
                && !member.is_some_and(|(name, id)| {
                    pigeon_protocol::mentions_user(&message.text, name, id)
                })
            {
                continue;
            }
            items.push(message);
            if items.len() > HISTORY_PAGE {
                break;
            }
        }
        let more = items.len() > HISTORY_PAGE;
        items.truncate(HISTORY_PAGE);
        items.reverse();
        Ok((items, more))
    }
    pub(crate) fn change_post(
        &self,
        actor: &str,
        channel: i64,
        id: i64,
        change: MessageChange,
        charge: impl FnOnce(&Message) -> Result<()>,
    ) -> Result<Message> {
        let cutoff = self.cutoff(self.chat_policy()?);
        let tx = self.db.unchecked_transaction()?;
        let mut msg = {
            let mut stmt=tx.prepare("SELECT id,client_id,sender,name,text,sent_at,recalled,recalled_by_admin,reply_json,state_json,channel FROM messages WHERE id=?1 AND channel=?2 AND text IS NOT NULL AND sent_at>=?3 AND recalled=0")?;
            let mut rows = stmt.query(params![id, channel, cutoff])?;
            read_post(rows.next()?.context("消息已撤回或已过期")?)?
        };
        match change {
            MessageChange::Edit(value) => {
                ensure!(msg.sender == actor, "只能编辑自己的消息");
                msg.text = value;
                msg.state.edited = true;
                tx.execute("UPDATE messages SET reply_json=json_set(reply_json,'$.excerpt',?1) WHERE channel=?2 AND reply_id=?3 AND json_valid(reply_json)",params![truncate_excerpt(&msg.text,120),channel,id])?;
            }
            MessageChange::Pin(enabled) => {
                msg.state.pinned = enabled;
                audit(
                    &tx,
                    actor,
                    if enabled { "pin" } else { "unpin" },
                    &format!("{channel}:{id}"),
                )?;
            }
            MessageChange::React(emoji) => {
                ensure!(REACTIONS.contains(&emoji.as_str()), "不支持的回应");
                let reactions = &mut msg.state.reactions;
                if reactions.get(actor) == Some(&emoji) {
                    reactions.remove(actor);
                } else {
                    ensure!(
                        reactions.contains_key(actor) || reactions.len() < 256,
                        "回应人数已达上限"
                    );
                    reactions.insert(actor.to_owned(), emoji);
                }
            }
        }
        charge(&msg)?;
        tx.execute(
            "UPDATE messages SET text=?1,state_json=?2 WHERE id=?3",
            params![msg.text, serde_json::to_string(&msg.state)?, id],
        )?;
        tx.commit()?;
        Ok(msg)
    }
}
pub(super) fn read_post(row: &rusqlite::Row<'_>) -> Result<Message> {
    let reply_json: Option<String> = row.get(8)?;
    Ok(Message {
        id: row.get(0)?,
        client_id: row.get::<_, String>(1)?.parse()?,
        channel: row.get(10)?,
        sender: row.get(2)?,
        name: row.get(3)?,
        text: row.get(4)?,
        sent_at: row.get(5)?,
        recalled: row.get(6)?,
        recalled_by_admin: row.get(7)?,
        reply: reply_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok()),
        state: serde_json::from_str::<MessageState>(&row.get::<_, String>(9)?)?,
    })
}
