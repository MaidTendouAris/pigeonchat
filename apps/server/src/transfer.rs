//! One bounded mailbox owns policy, reservations, leases and scheduling. The
//! community lock is only held to copy live authorization, never for file I/O.
mod budget;
mod r2;
mod storage;
mod streams;
use crate::{Community, store::now};
use anyhow::{Context, Result, bail, ensure};
use budget::Budget;
use pigeon_protocol::{ChannelId, Role, ServerFrame, files::*};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex, Weak, mpsc},
    time::{Duration, Instant},
};
use storage::Vault;
use streams::Pipe;
use tokio::{io::AsyncReadExt, runtime::Handle, sync::oneshot};
use uuid::Uuid;

pub(crate) struct User {
    pub device: Option<String>,
    pub session: u64,
    pub reading: Option<ChannelId>,
    pub files: bool,
    pub channel_media: bool,
    pub r2_sha256: bool,
    pub name: String,
    pub role: Role,
    pub room: Option<ChannelId>,
    pub chat: HashSet<ChannelId>,
    pub read: HashSet<ChannelId>,
    pub visible: HashSet<ChannelId>,
    pub connection: pigeon_protocol::SessionConnection,
    pub tx: crate::outbound::Outbound,
}
impl User {
    fn send(&self, e: FileEvent) {
        if self.files {
            let _ = self.tx.try_send(e.into());
        }
    }
}
#[derive(Default)]
pub(crate) struct View {
    pub revision: Option<u64>,
    pub users: HashMap<String, User>,
    pub rooms: HashSet<ChannelId>,
}
impl View {
    fn get(&self, id: &str) -> Result<&User> {
        self.users
            .get(id)
            .filter(|s| s.files && s.connection.close_reason().is_none())
            .context("对方离线或不支持文件，请等待上线后重试")
    }
    fn address(&self, from: &str, to: &str) -> Result<bool> {
        let a = self.get(from)?;
        let b = self.get(to)?;
        ensure!(
            b.room.is_none_or(|r| a.visible.contains(&r))
                && a.room.is_none_or(|r| b.visible.contains(&r)),
            "对方不可见"
        );
        let local = |ip: std::net::IpAddr| match ip.to_canonical() {
            std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            std::net::IpAddr::V6(ip) => {
                ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
            }
        };
        Ok(local(a.connection.remote_address().ip()) && local(b.connection.remote_address().ip()))
    }
}
enum Input {
    Command(String, u64, Uuid, Box<FileRequest>),
    Attach(String, Uuid, Pipe),
    Credit(Uuid, usize, oneshot::Sender<usize>),
    Finished(Uuid, Result<()>),
    Shutdown(oneshot::Sender<()>),
}
#[derive(Clone, Default)]
pub(crate) struct FileSummary {
    pub enabled: bool,
    pub user_up_kbps: u32,
    pub user_down_kbps: u32,
    pub user_mib: u32,
    pub user_count: u32,
    pub stored: HashMap<String, (u64, u32)>,
    pub rates: HashMap<String, [u64; 2]>,
    pub totals: HashMap<String, [u64; 2]>,
}

#[derive(Clone)]
pub(crate) struct Service(mpsc::SyncSender<Input>);
impl Service {
    pub fn open(
        root: &Path,
        days: u16,
        community: &Arc<Mutex<Community>>,
        quic_only: bool,
        summary: Arc<Mutex<FileSummary>>,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel(256);
        let Ok(runtime) = file_runtime() else {
            eprintln!("Could not start the file worker. File transfers disabled.");
            return Self(tx);
        };
        let handle = runtime.handle().clone();
        let Ok((vault, policy)) = Vault::open(root, days) else {
            eprintln!("Attachment database or file policy unavailable. File transfers disabled.");
            return Self(tx);
        };
        let Ok(mut budget) = Budget::new(&vault) else {
            eprintln!("Could not read file traffic counters. File transfers disabled.");
            return Self(tx);
        };
        let guard = community.lock().unwrap().guard.clone();
        budget.guard = Some(guard.clone());
        let mut state = Manager {
            guard,
            community: Arc::downgrade(community),
            tx: tx.clone(),
            runtime: handle,
            cloud: r2::Cloud::open(root, &vault),
            quic_only,
            policy,
            budget,
            view: View::default(),
            offers: HashMap::new(),
            tasks: VecDeque::new(),
            rates: HashMap::new(),
            served: HashMap::new(),
            last_cleanup: Instant::now(),
            last_summary: Instant::now(),
            user_window: HashMap::new(),
            user_total: HashMap::new(),
            summary,
            unread: HashMap::new(),
            pending_delete: vault.pending.clone(),
            auto_suspended: vault.suspended,
            vault,
        };
        state.refresh_summary(1.0);
        let _ = std::thread::Builder::new()
            .name("files".into())
            .spawn(move || state.run(rx));
        Self(tx)
    }
    pub fn submit(&self, id: &str, session: u64, request: Uuid, op: Box<FileRequest>) -> bool {
        self.0
            .try_send(Input::Command(id.into(), session, request, op))
            .is_ok()
    }
    pub async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        if self.0.try_send(Input::Shutdown(tx)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(2), rx).await;
        }
    }
    // TCP has no implicit QUIC session. Verify the same member identity against
    // this TLS connection and ticket, then check the live grant in the manager.
    pub async fn accept_tcp(
        &self,
        tls: tokio_rustls::TlsAcceptor,
        socket: tokio::net::TcpStream,
    ) -> Result<()> {
        socket.set_nodelay(true)?;
        self.accept_tls(tls.accept(socket).await?).await
    }
    pub async fn accept_tls<
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
    >(
        &self,
        mut connection: tokio_rustls::server::TlsStream<S>,
    ) -> Result<()> {
        ensure!(
            connection.get_ref().1.alpn_protocol() == Some(FILE_ALPN),
            "文件协议不匹配"
        );
        let ticket = Uuid::from_u128(connection.read_u128().await?);
        let proof = connection.get_ref().1.export_keying_material(
            [0u8; 32],
            FILE_EXPORTER,
            Some(ticket.as_bytes()),
        )?;
        let (input, out) = tokio::io::split(connection);
        self.attach_authenticated(
            ticket,
            proof,
            Pipe {
                out: Box::new(out),
                input: Box::new(input),
                quic: None,
                drain: None,
            },
        )
        .await
    }
    pub async fn accept_quic(
        &self,
        connection: quinn::Connection,
        out: quinn::SendStream,
        mut input: quinn::RecvStream,
    ) -> Result<()> {
        connection.set_send_window(u64::from(FILE_WINDOW));
        connection.set_receive_window(FILE_WINDOW.into());
        let ticket = Uuid::from_u128(input.read_u128().await?);
        let mut proof = [0; 32];
        connection
            .export_keying_material(&mut proof, FILE_EXPORTER, ticket.as_bytes())
            .map_err(|_| anyhow::anyhow!("无法绑定文件连接"))?;
        let _ = out.set_priority(-10);
        let stopped = out.stopped();
        self.attach_authenticated(
            ticket,
            proof,
            Pipe {
                out: Box::new(out),
                input: Box::new(input),
                quic: Some(connection),
                drain: Some(Box::pin(async move {
                    let _ = stopped.await;
                })),
            },
        )
        .await
    }
    async fn attach_authenticated(
        &self,
        ticket: Uuid,
        proof: [u8; 32],
        mut pipe: Pipe,
    ) -> Result<()> {
        let mut key = [0; 32];
        let mut signature = [0; 64];
        pipe.input.read_exact(&mut key).await?;
        pipe.input.read_exact(&mut signature).await?;
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
            .verify(&proof, &signature)
            .map_err(|_| anyhow::anyhow!("文件连接身份验证失败"))?;
        let id = hex::encode(ring::digest::digest(&ring::digest::SHA256, &key));
        let _ = self.0.try_send(Input::Attach(id, ticket, pipe));
        Ok(())
    }
}

struct Task {
    ticket: Uuid,
    card: Card,
    route: Route,
    receiver: String,
    sender_session: u64,
    receiver_session: u64,
    fraction: f64,
    rate: u32,
    sender_login: u64,
    receiver_login: u64,
    lan: bool,
    started: Option<Instant>,
    renew: Instant,
    progress: u64,
    listener: bool,
    via_quic: bool,
    r2: Option<r2::Object>,
    up: Option<Pipe>,
    down: Option<Pipe>,
    job: Option<tokio::task::JoinHandle<()>>,
    credit: Option<(usize, oneshot::Sender<usize>)>,
    state: String,
    grandfathered: bool,
}
impl Task {
    fn participants(&self) -> impl Iterator<Item = &str> {
        [self.up_id(), self.down_id()].into_iter().flatten()
    }
    fn up_id(&self) -> Option<&str> {
        (self.route != Route::Download).then_some(&self.card.sender)
    }
    fn down_id(&self) -> Option<&str> {
        (self.route != Route::Upload).then_some(&self.receiver)
    }
    fn tell(&self, v: &View, e: FileEvent) {
        for id in self.participants() {
            if let Ok(u) = v.get(id)
                && u.session
                    == if self.up_id() == Some(id) {
                        self.sender_login
                    } else {
                        self.receiver_login
                    }
            {
                u.send(e.clone())
            }
        }
    }
    fn bound(&self, u: &User, id: &str) -> bool {
        u.session
            == if self.up_id() == Some(id) {
                self.sender_session
            } else {
                self.receiver_session
            }
    }
    fn info(&self) -> TaskInfo {
        TaskInfo {
            ticket: self.ticket,
            id: self.card.file.id,
            user: self.up_id().unwrap_or(&self.receiver).into(),
            route: self.route,
            size: self.card.file.size,
            done: self.progress,
            state: self.state.clone(),
        }
    }
}
impl Drop for Task {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.abort();
        }
    }
}

struct FileUnread {
    session: u64,
    ids: HashSet<Uuid>,
    // A delayed receipt must not clear a newer publication.
    marker: std::cell::Cell<Uuid>,
}
struct Manager {
    guard: Arc<crate::protection::Protection>,
    community: Weak<Mutex<Community>>,
    runtime: Handle,
    cloud: r2::Cloud,
    quic_only: bool,
    tx: mpsc::SyncSender<Input>,
    policy: Policy,
    vault: Vault,
    view: View,
    budget: Budget,
    offers: HashMap<Uuid, (Card, u64)>,
    tasks: VecDeque<Task>,
    rates: HashMap<String, (Instant, u32)>,
    served: HashMap<(Route, String), Instant>,
    last_cleanup: Instant,
    last_summary: Instant,
    user_window: HashMap<String, [u64; 2]>,
    user_total: HashMap<String, [u64; 2]>,
    summary: Arc<Mutex<FileSummary>>,
    unread: HashMap<String, FileUnread>,
    pending_delete: HashSet<Uuid>,
    auto_suspended: bool,
}
impl Manager {
    fn run(&mut self, rx: mpsc::Receiver<Input>) {
        let runtime = self.runtime.clone();
        let _enter = runtime.enter();
        let mut next = Instant::now();
        loop {
            let msg = rx.recv_timeout(next.saturating_duration_since(Instant::now()));
            let Some(community) = self.community.upgrade() else {
                break;
            };
            if matches!(
                msg,
                Ok(Input::Command(..) | Input::Attach(..) | Input::Finished(..))
            ) || Instant::now() >= next
            {
                let c = community.lock().expect("community");
                let changed = c.file_view(&mut self.view);
                self.budget.voice = c.voice_bytes;
                drop(c);
                for id in changed {
                    self.send_unread(&id);
                }
            }
            drop(community);
            match msg {
                Ok(Input::Shutdown(ack)) => {
                    self.tasks.clear();
                    self.budget.settle(&self.vault);
                    let _ = ack.send(());
                    return;
                }
                Ok(Input::Command(id, s, request, op)) => {
                    if self.view.get(&id).is_ok_and(|u| u.session == s) {
                        let admin = matches!(
                            *op,
                            FileRequest::Configure { .. }
                                | FileRequest::Clean { .. }
                                | FileRequest::StopAll
                        );
                        let result = self.request(&id, request, *op);
                        if admin && result.is_err() {
                            let _ = self.vault.audit(&id, "files_rejected", "");
                        }
                        let error = result.err().map(|e| {
                            if e.downcast_ref::<rusqlite::Error>().is_some() {
                                "附件数据库写入失败，未应用更改".into()
                            } else {
                                e.to_string()
                            }
                        });
                        let _ = self.view.users[&id]
                            .tx
                            .try_send(ServerFrame::Result { id: request, error });
                    }
                }
                Ok(Input::Attach(id, ticket, pipe)) => self.attach(&id, ticket, pipe),
                Ok(Input::Credit(ticket, n, reply)) => {
                    if let Some(t) = self.tasks.iter_mut().find(|t| t.ticket == ticket) {
                        t.credit = Some((n, reply));
                    }
                }
                Ok(Input::Finished(ticket, result)) => {
                    if let Some(t) = self.tasks.iter().find(|t| t.ticket == ticket) {
                        let id = t.card.file.id;
                        let upload = t.route == Route::Upload;
                        let result = result.and_then(|_| self.valid(t)).and_then(|_| {
                            if upload {
                                let cloud = t.r2.as_ref().filter(|o| {
                                    o.verified.load(std::sync::atomic::Ordering::Relaxed)
                                });
                                return self.vault.commit(id, &self.policy, cloud).map(Some);
                            }
                            Ok(None)
                        });
                        match result {
                            Ok(card) => {
                                if let Some(c) = card {
                                    self.publish(&c);
                                }
                                self.end(ticket, "已完成", true)
                            }
                            Err(e) => self.end(ticket, &e.to_string(), false),
                        }
                    }
                }
                Err(_) => {}
            }
            if Instant::now() >= next {
                self.tick();
                next = Instant::now()
                    + Duration::from_millis(if self.tasks.is_empty() { 250 } else { 40 });
            }
        }
        self.budget.settle(&self.vault);
    }
    fn check_send(&self, actor: &str, f: &Offer, existing: bool) -> Result<()> {
        let u = self.view.get(actor)?;
        let p = &self.policy;
        if existing {
            p.classify(&f.name, f.size, f.target.room().is_some())?;
        } else {
            p.check(f)?
        }
        let room = f.target.room();
        ensure!(
            room.is_some() || !pigeon_protocol::bot::is_bot(actor),
            "仅支持频道附件"
        );
        let ok = |right| p.allows(right, actor, u.role, room);
        ensure!(ok(Right::Send), "没有发送文件的权限");
        ensure!(
            p.channel_rules(room.is_some()).is_some()
                || f.size <= mib(p.small_mib)
                || (p.large && ok(Right::Large)),
            "没有大文件权限"
        );
        if let Some(r) = room {
            ensure!(
                p.channel && u.chat.contains(&r) && ok(Right::Share),
                "语音频道仅支持文本，或没有文字频道分享权限"
            );
            ensure!(u.reading == Some(r), "文字频道已切换");
        } else {
            ensure!(p.private, "私聊附件已关闭");
        }
        match f.route {
            Route::Upload => ensure!(
                (p.store || p.channel_rules(room.is_some()).is_some())
                    && ok(Right::Store)
                    && self.vault.days > 0,
                "留存需要开启历史和留存权限"
            ),
            Route::Relay => ensure!(p.relay && ok(Right::Relay), "未授权中转"),
            Route::Direct => ensure!(
                !self.guard.config.proxied() && !u.connection.is_wss() && (p.public || p.lan),
                "直连已关闭"
            ),
            _ => bail!("无效发送方式"),
        }
        Ok(())
    }
    fn check_offline(&self, actor: &str, to: &str) -> Result<()> {
        let u = self.view.get(actor)?;
        ensure!(
            self.policy.offline && u.role >= Role::Member,
            "对方离线，未获离线投递权限，请等待上线后重试"
        );
        let contact = self.community.upgrade().is_some_and(|c| {
            c.lock()
                .expect("community")
                .file_contact(actor, u.session, to)
        });
        if !contact {
            let known = self.vault.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM mailbox WHERE recipient=?1 AND sender=?2 AND sent_at>=?3)",
                rusqlite::params![actor, to, now()-86400*i64::from(self.vault.days.min(7))],
                |r| r.get::<_, bool>(0),
            )?;
            ensure!(known, "只能向已有会话或留言联系人离线投递");
        }
        let role = self
            .vault
            .db
            .query_row(
                "SELECT role FROM users WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM bans WHERE id=?1)",
                [to],
                |r| r.get::<_, i64>(0),
            )
            .context("收件人不可用")?;
        ensure!(
            self.policy
                .allows(Right::Receive, to, Role::from_level(role)?, None),
            "收件人无权限"
        );
        Ok(())
    }
    fn can_read(&self, actor: &str, card: &Card) -> bool {
        let Ok(u) = self.view.get(actor) else {
            return false;
        };
        let f = &card.file;
        let p = &self.policy;
        let room = f.target.room();
        if room.is_none() && pigeon_protocol::bot::is_bot(actor) {
            return false;
        }
        let ok = |right| p.allows(right, actor, u.role, room);
        if p.classify(&f.name, f.size, room.is_some()).is_err()
            || !ok(Right::Receive)
            || (p.channel_rules(room.is_some()).is_none()
                && f.size > mib(p.small_mib)
                && (!p.large || !ok(Right::Large)))
            || (f.route == Route::Relay && (!p.relay || !ok(Right::Relay)))
        {
            return false;
        }
        match &f.target {
            Target::Room(r) => p.channel && u.read.contains(r),
            Target::User(id) => p.private && (actor == id || actor == card.sender),
        }
    }
    fn valid(&self, t: &Task) -> Result<()> {
        let f = &t.card.file;
        ensure!(
            self.policy.enabled && !self.pending_delete.contains(&f.id) && t.card.expires > now(),
            "已停传、撤回或过期"
        );
        for id in t.participants() {
            let u = self.view.get(id)?;
            ensure!(
                f.target.room().is_none_or(|r| u.reading == Some(r)),
                "文字频道已切换"
            );
            ensure!(t.bound(u, id), "连接或频道已切换，请重新授权");
        }
        if let Some(id) = t.up_id() {
            self.check_send(id, f, t.grandfathered)?;
        }
        if let Some(id) = t.down_id() {
            ensure!(self.can_read(id, &t.card), "接收权限已撤销");
        }
        if t.route == Route::Upload {
            ensure!(!self.vault.fault, "服务器磁盘异常，留存已停止");
            if let Target::User(to) = &f.target {
                if self.view.users.contains_key(to) {
                    self.view.address(&t.card.sender, to)?;
                    ensure!(self.can_read(to, &t.card), "收件权限已变更");
                } else {
                    // The recipient may disconnect after we accept the upload.
                    // Recheck the same contact and permissions before committing.
                    self.check_offline(&t.card.sender, to)?;
                }
            }
        }
        if t.route == Route::Download {
            ensure!(
                !self.vault.fault
                    && self.policy.can_download(f)
                    && self.vault.days > 0
                    && self
                        .vault
                        .records
                        .get(&f.id)
                        .is_some_and(|r| r.ready && !self.vault.expired(r, &self.view)),
                "不允许下载或已过期"
            );
        }
        if matches!(t.route, Route::Direct | Route::Relay) {
            let lan = self.view.address(&t.card.sender, &t.receiver)?;
            if t.route == Route::Direct {
                ensure!(!self.guard.config.proxied(), "代理模式下直连已关闭");
                ensure!(
                    t.lan == lan
                        && if lan {
                            self.policy.lan
                        } else {
                            self.policy.public
                        },
                    "直连路径变更或已被服主关闭"
                );
            }
        }
        Ok(())
    }
    fn send_unread(&self, actor: &str) {
        if let Some(state) = self.unread.get(actor)
            && let Some(user) = self.view.users.get(actor)
            && user.session == state.session
        {
            let mut counts = HashMap::<i64, u16>::new();
            for id in &state.ids {
                if let Ok(card) = self.card(*id)
                    && let Some(r) = card.file.target.room()
                    && self.policy.enabled
                    && self.can_read(actor, card)
                    && card.sender != actor
                {
                    *counts.entry(r).or_default() += 1;
                }
            }
            let marker = Uuid::new_v4();
            state.marker.set(marker);
            user.send(FileEvent::Unread {
                marker,
                rooms: counts.into_iter().collect(),
            });
        }
    }
    fn publish(&mut self, c: &Card) {
        for (id, u) in &self.view.users {
            if id == &c.sender
                || (self.can_read(id, c)
                    && c.file.target.room().is_none_or(|r| u.reading == Some(r)))
            {
                u.send(FileEvent::Published(c.clone()));
            }
            if c.file.target.room().is_some()
                && id != &c.sender
                && let Some(state) = self.unread.get_mut(id)
            {
                state.ids.insert(c.file.id);
                if self.can_read(id, c) {
                    self.send_unread(id);
                }
            }
        }
    }
    fn expire(&mut self, id: Uuid, reason: &str) -> Result<()> {
        let card = if let Some((c, _)) = self.offers.remove(&id) {
            c
        } else {
            let c = self
                .vault
                .records
                .get(&id)
                .context("附件不存在")?
                .card
                .clone();
            self.pending_delete.insert(id);
            c
        };
        let tickets = self
            .tasks
            .iter()
            .filter(|t| t.card.file.id == id)
            .map(|t| t.ticket)
            .collect::<Vec<_>>();
        for ticket in tickets {
            self.end(ticket, reason, false);
        }
        for (who, u) in &self.view.users {
            if *who == card.sender
                || (self.can_read(who, &card)
                    && card.file.target.room().is_none_or(|r| u.reading == Some(r)))
            {
                u.send(FileEvent::Removed {
                    id,
                    reason: reason.into(),
                });
            }
        }
        for who in self.view.users.keys() {
            if self
                .unread
                .get_mut(who)
                .is_some_and(|state| state.ids.remove(&id))
                && self.can_read(who, &card)
            {
                self.send_unread(who);
            }
        }
        if self.pending_delete.contains(&id) {
            self.vault.remove(id)?;
            self.pending_delete.remove(&id);
        }
        Ok(())
    }
    fn card(&self, id: Uuid) -> Result<&Card> {
        ensure!(!self.pending_delete.contains(&id), "附件已撤回");
        self.offers
            .get(&id)
            .map(|(c, _)| c)
            .or_else(|| {
                self.vault
                    .records
                    .get(&id)
                    .filter(|r| r.ready && !self.vault.expired(r, &self.view))
                    .map(|r| &r.card)
            })
            .filter(|c| c.expires > now())
            .context("附件不可用，已过期或发送者离线")
    }
    fn list(&self, actor: &str, request: Uuid, inbox: bool, before: Option<(i64, Uuid)>) {
        let u = &self.view.users[actor];
        let room = if inbox { None } else { u.reading };
        let mut cards: Vec<_> = self
            .offers
            .keys()
            .chain(self.vault.records.keys())
            .filter_map(|id| self.card(*id).ok())
            .filter(|c| {
                c.file.target.room() == room
                    && self.can_read(actor, c)
                    && before.is_none_or(|b| (c.created, c.file.id) < b)
            })
            .collect();
        cards.sort_unstable_by_key(|c| std::cmp::Reverse((c.created, c.file.id)));
        let more = cards.len() > PAGE;
        u.send(FileEvent::Page {
            request: pigeon_protocol::bot::is_bot(actor).then_some(request),
            room,
            cards: cards.into_iter().take(PAGE).cloned().collect(),
            more,
            first: before.is_none(),
        });
    }
    fn plan(&self, manual: bool) -> Vec<(Uuid, u64)> {
        self.vault.preview(
            &self.policy,
            &self.tasks.iter().map(|t| t.card.file.id).collect(),
            manual,
        )
    }
    fn status(&self, actor: &str, inspect: bool) {
        let u = &self.view.users[actor];
        let mut p = self.policy.clone();
        if self.guard.config.proxied() || u.connection.is_wss() {
            p.lan = false;
            p.public = false;
        }
        // Older v2 clients use deny_unknown_fields on Policy.
        if !u.channel_media && p.channel_media.take().is_some() {
            p.channel = false;
        }
        let activity = if u.role >= Role::Admin && inspect && !pigeon_protocol::bot::is_bot(actor) {
            let (used, reserved) = self.vault.counters();
            let mut a = self.budget.activity(&self.vault);
            if u.role == Role::Owner {
                a.r2 = Some(self.cloud.status(&self.vault));
            }
            if self.auto_suspended {
                a.reason.push_str("　自动清理等待服主确认");
            }
            if self.vault.fault {
                a.reason.push_str("　留存目录异常，已暂停留存");
            }
            for peer in self.view.users.values() {
                let stats = peer.connection.stats();
                a.session_rx += stats.udp_rx.bytes;
                a.session_tx += stats.udp_tx.bytes;
            }
            a.tasks = self
                .tasks
                .iter()
                .map(|t| {
                    let mut info = t.info();
                    // Never leak an Owner's identity fingerprint to non-Owner Admins.
                    if u.role != Role::Owner
                        && let Some(peer) = self.view.users.get(&info.user)
                        && !pigeon_protocol::can_view_fingerprint(u.role, peer.role)
                    {
                        info.user = peer.name.clone();
                    }
                    info
                })
                .collect();
            a.free = self.vault.free();
            a.used = used;
            a.reserved = reserved;
            a.count = self.vault.records.len();
            if u.role == Role::Owner {
                a.cleanup = self.plan(true);
            }
            Some(Box::new(a))
        } else {
            None
        };
        if u.role != Role::Owner {
            p.deny.retain(|d| {
                d.member.as_deref().is_none_or(|id| id == actor)
                    && d.channel.is_none_or(|r| u.visible.contains(&r))
            });
        }
        u.send(FileEvent::Status {
            policy: Box::new(p),
            activity,
        });
    }
    fn request(&mut self, actor: &str, request: Uuid, r: FileRequest) -> Result<()> {
        use FileRequest::*;
        let u = self.view.get(actor)?;
        let owner = u.role == Role::Owner && !pigeon_protocol::bot::is_bot(actor);
        match r {
            Inspect => {
                self.status(actor, true);
                if !self
                    .unread
                    .get(actor)
                    .is_some_and(|state| state.session == u.session)
                {
                    let mut ids = self.vault.unread(actor)?;
                    ids.extend(
                        self.offers
                            .keys()
                            .copied()
                            .filter(|id| self.offers[id].0.file.target.room().is_some()),
                    );
                    self.unread.insert(
                        actor.to_owned(),
                        FileUnread {
                            session: u.session,
                            ids,
                            marker: Default::default(),
                        },
                    );
                    self.send_unread(actor);
                }
                return Ok(());
            }
            R2(command) => {
                ensure!(owner, "只有服主可修改 R2 配置");
                self.cloud.command(*command, &self.vault, actor)?;
                self.status(actor, true);
                return Ok(());
            }
            Configure {
                mut policy,
                finish_existing,
            } => {
                ensure!(owner, "只有服主可修改文件策略");
                ensure!(
                    policy.revision == self.policy.revision,
                    "策略版本已变化，请刷新后重试"
                );
                ensure!(
                    u.channel_media
                        || (policy.channel_media.is_none() && self.policy.channel_media.is_none()),
                    "请升级客户端后管理文字频道附件"
                );
                policy.validate()?;
                policy.revision += 1;
                let suspend = (policy.total_mib < self.policy.total_mib
                    || policy.high < self.policy.high)
                    && !self.vault.records.is_empty();
                self.vault.configure(actor, &policy, suspend)?;
                self.auto_suspended |= suspend;
                self.policy = *policy;
                for t in &mut self.tasks {
                    t.grandfathered = finish_existing && t.started.is_some();
                }
                self.tick();
                for id in self.view.users.keys() {
                    self.status(id, id == actor);
                    self.send_unread(id);
                }
                return Ok(());
            }
            StopAll => {
                ensure!(owner, "只有服主可紧急停传");
                self.vault.audit(actor, "files_stop", "")?;
                self.stop();
                return Ok(());
            }
            Clean { preview } => {
                ensure!(owner, "只有服主可清理留存");
                ensure!(self.plan(true) == preview, "预览已变化，请刷新并重新确认");
                self.vault
                    .audit(actor, "files_cleanup", &preview.len().to_string())?;
                for (id, _) in preview {
                    self.expire(id, "服主清理了留存文件")?;
                }
                self.vault
                    .db
                    .execute("DELETE FROM meta WHERE key='files_hold'", [])?;
                self.auto_suspended = false;
                self.status(actor, true);
                return Ok(());
            }
            _ => ensure!(self.policy.enabled, "文件传输已关闭"),
        }
        if matches!(r, Publish(_) | Accept { .. } | List { .. } | Seen { .. }) {
            let slot = self
                .rates
                .entry(actor.into())
                .or_insert((Instant::now(), 0));
            if slot.0.elapsed() >= Duration::from_secs(10) {
                *slot = (Instant::now(), 0);
            }
            slot.1 += 1;
            ensure!(slot.1 <= 32, "文件请求过多，请 10 秒后重试");
        }
        match r {
            Publish(f) => {
                self.check_send(actor, &f, false)?;
                if let Target::User(to) = &f.target {
                    ensure!(actor != to && valid_digest(to), "请选择一位其他成员");
                    if self.view.users.contains_key(to) {
                        self.view.address(actor, to)?;
                    } else {
                        ensure!(
                            f.route == Route::Upload,
                            "对方离线，请等待上线或主动选择允许的离线留存"
                        );
                        self.check_offline(actor, to)?;
                    }
                }
                if let Some(c) = self
                    .offers
                    .get(&f.id)
                    .map(|v| &v.0)
                    .or_else(|| self.vault.records.get(&f.id).map(|r| &r.card))
                {
                    ensure!(
                        c.file == f && c.sender == actor && !self.pending_delete.contains(&f.id),
                        "任务标识或文件版本冲突"
                    );
                    if f.route != Route::Upload || self.vault.records[&f.id].ready {
                        u.send(FileEvent::Published(c.clone()));
                        return Ok(());
                    }
                    return self.enqueue(c.clone(), String::new(), Route::Upload);
                }
                let created = now();
                let upload = f.route == Route::Upload;
                let expires = created
                    + if upload {
                        3600 * i64::from(self.policy.partial_hours)
                    } else {
                        86400
                    };
                let card = Card {
                    sender: actor.into(),
                    author: u.name.clone(),
                    created,
                    expires,
                    unavailable: None,
                    file: f,
                };
                if let Target::User(to) = &card.file.target
                    && self.view.users.contains_key(to)
                {
                    ensure!(self.can_read(to, &card), "对方无接收权限");
                }
                if upload {
                    self.check_slot(actor, Route::Upload, &card.file)?;
                    self.vault.reserve_for(
                        card.clone(),
                        &self.policy,
                        self.cloud.prefer_remote(&self.vault, &card.file),
                    )?;
                    self.enqueue(card, String::new(), Route::Upload)?;
                } else {
                    ensure!(
                        self.offers.len() < 512
                            && self.offers.values().filter(|x| x.0.sender == actor).count() < 32,
                        "在线分享已满，请先撤回旧分享"
                    );
                    if card.file.route == Route::Relay {
                        self.check_slot(actor, Route::Relay, &card.file)?;
                    }
                    if let Target::User(to) = &card.file.target
                        && card.file.route == Route::Direct
                    {
                        let lan = self.view.address(actor, to)?;
                        ensure!(
                            if lan {
                                self.policy.lan
                            } else {
                                self.policy.public
                            },
                            "当前直连地址范围已禁用"
                        );
                    }
                    self.offers.insert(card.file.id, (card.clone(), u.session));
                    self.publish(&card);
                }
            }
            Seen { room, marker } => {
                if !self
                    .unread
                    .get(actor)
                    .is_some_and(|state| state.session == u.session && state.marker.get() == marker)
                {
                    return Ok(());
                }
                ensure!(
                    u.reading == Some(room) && u.read.contains(&room),
                    "请先打开文字频道"
                );
                let seen: Vec<_> = self
                    .unread
                    .get(actor)
                    .into_iter()
                    .flat_map(|state| &state.ids)
                    .copied()
                    .filter(|id| {
                        self.card(*id).is_ok_and(|c| {
                            c.file.target.room() == Some(room) && self.can_read(actor, c)
                        })
                    })
                    .collect();
                if seen.iter().any(|id| self.vault.records.contains_key(id)) {
                    self.vault.seen(actor, room)?;
                }
                if let Some(state) = self.unread.get_mut(actor) {
                    for id in seen {
                        state.ids.remove(&id);
                    }
                }
                self.send_unread(actor);
            }
            List { inbox, before } => {
                ensure!(inbox || u.reading.is_some(), "请先打开文字频道");
                self.list(actor, request, inbox, before);
            }
            Accept { id, route } => {
                let c = self.card(id)?.clone();
                ensure!(
                    self.can_read(actor, &c)
                        && c.unavailable.is_none()
                        && c.file.target.room().is_none_or(|r| u.reading == Some(r)),
                    "附件无权访问或已失效"
                );
                ensure!(
                    if c.file.route == Route::Upload {
                        route == Route::Download && self.policy.can_download(&c.file)
                    } else {
                        actor != c.sender && c.file.route == route
                    },
                    "需要双方重新确认传输方式或下载已关闭"
                );
                self.enqueue(c, actor.into(), route)?;
            }
            Reject { id } => {
                let c = self.card(id)?;
                ensure!(
                    matches!(&c.file.target,Target::User(to) if to==actor)
                        && self.can_read(actor, c),
                    "不能拒绝此分享"
                );
                self.expire(id, "收件人拒收")?;
            }
            Remove { id } => {
                let c = self.card(id).or_else(|_| {
                    self.vault
                        .records
                        .get(&id)
                        .map(|r| &r.card)
                        .context("附件不存在")
                })?;
                let room = c.file.target.room();
                ensure!(
                    (actor == c.sender && self.policy.allows(Right::Remove, actor, u.role, room))
                        || (self.policy.allows(Right::Manage, actor, u.role, room)
                            && room.is_none_or(|r| u.visible.contains(&r))),
                    "无权撤回此文件"
                );
                self.vault.audit(actor, "files_remove", &id.to_string())?;
                self.expire(id, "附件已撤回")?;
            }
            Cancel { ticket } => {
                let t = self
                    .tasks
                    .iter()
                    .find(|t| t.ticket == ticket)
                    .context("任务已结束")?;
                let manage = !pigeon_protocol::bot::is_bot(actor)
                    && self
                        .policy
                        .allows(Right::Manage, actor, u.role, t.card.file.target.room())
                    && t.card
                        .file
                        .target
                        .room()
                        .is_none_or(|r| u.visible.contains(&r));
                ensure!(
                    t.participants().any(|id| actor == id && t.bound(u, id)) || owner || manage,
                    "无权取消"
                );
                if owner || manage {
                    self.vault
                        .audit(actor, "files_cancel", &ticket.to_string())?;
                }
                self.end(ticket, "已停止，可重新授权后续传", false);
            }
            Listening {
                ticket,
                port,
                fingerprint,
            } => {
                ensure!(
                    (port == 0 || port >= 1024) && valid_digest(&fingerprint),
                    "直连地址无效"
                );
                let t = self
                    .tasks
                    .iter_mut()
                    .find(|t| t.ticket == ticket)
                    .context("授权已过期")?;
                ensure!(
                    t.started.is_some()
                        && t.route == Route::Direct
                        && t.card.sender == actor
                        && t.bound(u, actor)
                        && !t.listener,
                    "直连授权无效"
                );
                t.listener = true;
                self.view.get(&t.receiver)?.send(FileEvent::Ready {
                    ticket,
                    port,
                    fingerprint,
                });
            }
            Report {
                ticket,
                bytes,
                done,
            } => {
                let t = self
                    .tasks
                    .iter_mut()
                    .find(|t| t.ticket == ticket)
                    .context("授权已过期")?;
                ensure!(
                    t.started.is_some()
                        && (t.route == Route::Direct
                            || (t.route == Route::Download && t.r2.is_some() && t.job.is_none()))
                        && t.receiver == actor
                        && t.bound(u, actor)
                        && bytes <= t.card.file.size,
                    "直连进度无效"
                );
                t.progress = bytes;
                if done && bytes == t.card.file.size {
                    if let Some(o) = &t.r2 {
                        o.verified.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    self.end(ticket, "对方已校验接收", true);
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn check_slot(&self, actor: &str, route: Route, file: &Offer) -> Result<()> {
        let p = &self.policy;
        ensure!(
            self.tasks.len() < p.queue as usize + 8
                && self.tasks.iter().filter(|t| t.started.is_none()).count() < p.queue as usize
                && self
                    .tasks
                    .iter()
                    .filter(|t| t.participants().any(|id| id == actor))
                    .count()
                    < 16,
            "文件队列已满，稍后重试"
        );
        if route != Route::Direct {
            ensure!(!p.paused, "服主已暂停服务器文件流量");
            if route == Route::Relay {
                ensure!(self.budget.reason.is_empty(), "语音保护中，稍后重试");
            }
            if route != Route::Upload {
                ensure!(
                    self.budget.remaining(p) >= file.size
                        || (route == Route::Download
                            && self.cloud.download_key(&self.vault, file).is_some()),
                    "当日服务器文件出口余额不足"
                );
            }
        }
        Ok(())
    }
    fn enqueue(&mut self, card: Card, receiver: String, route: Route) -> Result<()> {
        let id = card.file.id;
        ensure!(
            !self
                .tasks
                .iter()
                .any(|t| t.card.file.id == id && t.receiver == receiver),
            "任务已在传输队列中"
        );
        let mut lan = false;
        let sender_session = if route != Route::Download {
            self.check_slot(&card.sender, route, &card.file)?;
            let s = self.view.get(&card.sender)?.session;
            if route != Route::Upload {
                ensure!(self.offers.get(&id).is_some_and(|o| o.1 == s), "分享已失效");
                lan = self.view.address(&card.sender, &receiver)?;
            }
            s
        } else {
            0
        };
        let receiver_session = if route != Route::Upload {
            self.check_slot(&receiver, route, &card.file)?;
            self.view.get(&receiver)?.session
        } else {
            0
        };
        let ticket = Uuid::new_v4();
        let sender_login = self.view.users.get(&card.sender).map_or(0, |u| u.session);
        let receiver_login = self.view.users.get(&receiver).map_or(0, |u| u.session);
        let t = Task {
            ticket,
            card,
            route,
            receiver,
            lan,
            fraction: 0.,
            rate: 0,
            sender_login,
            receiver_login,
            sender_session,
            receiver_session,
            started: None,
            renew: Instant::now(),
            listener: false,
            via_quic: false,
            r2: None,
            progress: 0,
            up: None,
            down: None,
            job: None,
            credit: None,
            state: "排队中".into(),
            grandfathered: false,
        };
        self.valid(&t)?;
        t.tell(&self.view, FileEvent::Queued { ticket, id });
        self.tasks.push_back(t);
        Ok(())
    }
    fn attach(&mut self, key: &str, ticket: Uuid, pipe: Pipe) {
        // The proof identifies a signing device. A bot file belongs to the
        // current attached account and session, never to the device as a user.
        let id = if self.view.users.contains_key(key) {
            key
        } else {
            let Some((id, _)) = self
                .view
                .users
                .iter()
                .find(|(_, u)| u.device.as_deref() == Some(key))
            else {
                return;
            };
            id.as_str()
        };
        let Ok(u) = self.view.get(id) else { return };
        let Some(t) = self.tasks.iter().find(|t| t.ticket == ticket) else {
            return;
        };
        if !t.bound(u, id) || t.started.is_none() || t.job.is_some() || self.valid(t).is_err() {
            return;
        }
        let t = self.tasks.iter_mut().find(|t| t.ticket == ticket).unwrap();
        if !t.participants().any(|member| member == id) {
            return;
        }
        t.via_quic |= pipe.quic.is_some();
        if t.route == Route::Direct {
            let Some(connection) = &pipe.quic else { return };
            if !t.listener
                || connection.remote_address().ip().to_canonical()
                    != u.connection.remote_address().ip().to_canonical()
            {
                return;
            }
            if t.down_id() == Some(id) && t.down.is_none() {
                t.down = Some(pipe);
                self.view.users[&t.card.sender].send(FileEvent::DirectQuic { ticket });
            } else if t.up_id() == Some(id)
                && let Some(receiver) = t.down.take()
            {
                t.job = Some(self.runtime.spawn(streams::rendezvous(pipe, receiver)));
            }
            return;
        }
        if t.up_id() == Some(id) && t.up.is_none() {
            t.up = Some(pipe);
        } else if t.down_id() == Some(id) && t.down.is_none() {
            t.down = Some(pipe);
        } else {
            return;
        }
        if t.up.is_some() == t.up_id().is_some() && t.down.is_some() == t.down_id().is_some() {
            let path = self
                .vault
                .records
                .get(&t.card.file.id)
                .map(|r| self.vault.path(r.blob, r.ready));
            let transfer = streams::Transfer {
                meter: self.budget.meter.clone(),
                cloud: t.r2.as_ref().and_then(|o| self.cloud.fetch(o)),
                remote_only: self
                    .vault
                    .records
                    .get(&t.card.file.id)
                    .is_some_and(|r| self.vault.cloud_only.contains(&r.blob)),
                min_free: mib(self.policy.free_mib),
                tx: self.tx.clone(),
                ticket,
                file: t.card.file.clone(),
                up: t.up.take(),
                down: t.down.take(),
                path,
            };
            t.job = Some(self.runtime.spawn(transfer.run()));
        }
    }
    fn end(&mut self, ticket: Uuid, text: &str, success: bool) {
        if let Some(i) = self.tasks.iter().position(|t| t.ticket == ticket) {
            let t = self.tasks.remove(i).unwrap();
            self.cloud.finished(&t, success);
            let id = t.card.file.id;
            t.tell(
                &self.view,
                FileEvent::State {
                    ticket,
                    id,
                    text: text.into(),
                    ended: true,
                    success,
                },
            );
            if success
                && t.card.file.target.room().is_none()
                && matches!(t.route, Route::Direct | Route::Relay)
            {
                self.offers.remove(&id);
            }
        }
    }
    fn stop(&mut self) {
        while let Some(t) = self.tasks.front() {
            self.end(t.ticket, "服主已停止传输", false);
        }
        for id in self.offers.keys().copied().collect::<Vec<_>>() {
            let _ = self.expire(id, "服主已停止分享");
        }
    }
    fn refresh_summary(&mut self, elapsed: f64) {
        let elapsed = elapsed.max(0.25);
        let mut stored = HashMap::<String, (u64, u32)>::new();
        for r in self.vault.records.values() {
            if !self.vault.expired(r, &self.view) {
                let entry = stored.entry(r.card.sender.clone()).or_default();
                if !r.cloud_only {
                    entry.0 = entry.0.saturating_add(r.card.file.size);
                }
                entry.1 = entry.1.saturating_add(1);
            }
        }
        let rates = std::mem::take(&mut self.user_window)
            .into_iter()
            .map(|(id, [rx, tx])| {
                (
                    id,
                    [(rx as f64 / elapsed) as u64, (tx as f64 / elapsed) as u64],
                )
            })
            .collect();
        self.user_total
            .retain(|id, _| self.view.users.contains_key(id));
        let mut out = self.summary.lock().expect("file summary");
        out.enabled = self.policy.enabled;
        out.user_up_kbps = self.policy.user_up_kbps;
        out.user_down_kbps = self.policy.user_down_kbps;
        out.user_mib = self.policy.user_mib;
        out.user_count = self.policy.user_count;
        out.stored = stored;
        out.rates = rates;
        out.totals = self.user_total.clone();
    }
    fn tick(&mut self) {
        self.unread.retain(|id, state| {
            self.view
                .users
                .get(id)
                .is_some_and(|u| u.session == state.session)
        });
        if self.cloud.tick(&self.vault, &self.tasks) {
            for (id, u) in &self.view.users {
                if u.role == Role::Owner && u.files {
                    self.status(id, true);
                }
            }
        }
        let quic_files = self.tasks.iter().any(|t| t.via_quic);
        let changed = self
            .budget
            .sample(&self.view, &self.vault, &self.policy, quic_files);
        if !self.policy.enabled && (!self.tasks.is_empty() || !self.offers.is_empty()) {
            self.stop();
        }
        if self.last_cleanup.elapsed() >= Duration::from_secs(2) {
            self.last_cleanup = Instant::now();
            self.rates
                .retain(|_, r| r.0.elapsed() < Duration::from_secs(10));
            let stale: Vec<_> = self
                .vault
                .records
                .iter()
                .filter(|(id, r)| {
                    self.pending_delete.contains(id) || self.vault.expired(r, &self.view)
                })
                .map(|(&id, _)| id)
                .take(32)
                .collect();
            for id in stale {
                let _ = self.expire(id, "留存到期或频道已删除");
            }
            if self.policy.enabled
                && self.policy.auto_clean
                && !self.auto_suspended
                && self.pending_delete.is_empty()
            {
                for (id, _) in self.plan(false) {
                    if self.expire(id, "留存空间不足，已提前清理").is_err() {
                        break;
                    }
                }
            }
        }
        let stale:Vec<_>=self.offers.iter().filter(|(_, (c,s))|{
            c.expires<=now()||!self.view.get(&c.sender).is_ok_and(|u|u.session==*s)
            || self.check_send(&c.sender,&c.file,self.tasks.iter().any(|t|t.card.file.id==c.file.id&&t.grandfathered)).is_err()
            || matches!(&c.file.target,Target::User(to) if !self.can_read(to,c)||self.view.address(&c.sender,to).is_err())
        }).map(|(&id,_)|id).collect();
        for id in stale {
            let _ = self.expire(id, "分享已过期、离线或权限变化");
        }
        let disk_low = self.tasks.iter().any(|t| t.route == Route::Upload)
            && self
                .vault
                .free()
                .is_none_or(|n| n < mib(self.policy.free_mib));
        let mut stop = vec![];
        for t in &self.tasks {
            if t.route == Route::Upload
                && disk_low
                && !t.r2.as_ref().map_or_else(
                    || self.cloud.prefer_remote(&self.vault, &t.card.file),
                    |o| !o.keep_local,
                )
            {
                stop.push((t.ticket, "服务器磁盘安全余量不足，请稍后重试".into()));
            } else if let Err(e) = self.valid(t) {
                stop.push((t.ticket, e.to_string()));
            } else if t
                .started
                .is_some_and(|s| s.elapsed().as_secs() > t.r2.as_ref().map_or(30, |o| o.deadline))
                && (if t.route == Route::Direct {
                    !t.listener
                } else {
                    t.job.is_none()
                })
            {
                stop.push((t.ticket, "对端未就绪，已超时".into()));
            } else if t.started.is_none() && t.renew.elapsed().as_secs() > 600 {
                stop.push((t.ticket, "等待超时，请重试".into()));
            }
        }
        for (ticket, reason) in stop {
            self.end(ticket, &reason, false);
        }
        let p = &self.policy;
        let mut count = HashMap::<Route, u32>::new();
        let mut up = HashMap::<String, u32>::new();
        let mut down = up.clone();
        let mut active = HashSet::new();
        let mut server_per_identity = HashMap::<String, u32>::new();
        self.served
            .retain(|(_, id), _| self.view.users.contains_key(id));
        let mut people = HashSet::new();
        // Keep active streams. Within each route prioritize one job per identity,
        // then the identity that has waited longest since its last start.
        let mut order: Vec<_> = (0..self.tasks.len()).collect();
        order.sort_by_cached_key(|&i| {
            let t = &self.tasks[i];
            let key = (t.route, t.up_id().unwrap_or(&t.receiver).to_owned());
            let last = self.served.get(&key).copied();
            (t.started.is_none(), !people.insert(key), last)
        });
        for i in order {
            let t = &self.tasks[i];
            let n = *count.get(&t.route).unwrap_or(&0);
            let direct = t.route == Route::Direct;
            let allowed = match t.route {
                Route::Direct => {
                    up.get(&t.card.sender).copied().unwrap_or(0) < p.direct_up
                        && down.get(&t.receiver).copied().unwrap_or(0) < p.direct_down
                }
                Route::Relay => n < p.relays,
                Route::Upload => n < p.uploads,
                Route::Download => n < p.downloads_max,
            };
            if !allowed {
                continue;
            }
            if !direct {
                if t.participants()
                    .any(|id| server_per_identity.get(id).copied().unwrap_or(0) >= 6)
                {
                    continue;
                }
                for id in t.participants() {
                    *server_per_identity.entry(id.into()).or_default() += 1;
                }
            }
            if direct {
                *up.entry(t.card.sender.clone()).or_default() += 1;
                *down.entry(t.receiver.clone()).or_default() += 1;
            }
            *count.entry(t.route).or_default() += 1;
            active.insert(t.ticket);
        }
        let mut overflow = vec![];
        let mut offline = vec![];
        for t in &mut self.tasks {
            let ticket = t.ticket;
            let direct = t.route == Route::Direct;
            if !active.contains(&ticket) && t.started.is_none() {
                continue;
            }
            let text = if !active.contains(&ticket) {
                "并发限额，排队中"
            } else if direct && t.via_quic && self.budget.voice_blocked() {
                "语音保护暂停，网络稳定后恢复"
            } else if !direct && !self.budget.reason.is_empty() {
                self.budget.reason.as_str()
            } else {
                "传输中"
            };
            if text != t.state {
                t.state = text.into();
                t.tell(
                    &self.view,
                    FileEvent::State {
                        ticket,
                        id: t.card.file.id,
                        text: text.into(),
                        ended: false,
                        success: false,
                    },
                );
            }
            let kbps = if direct {
                let max = [&t.card.sender, &t.receiver]
                    .into_iter()
                    .map(|id| up.get(id).copied().unwrap_or(0) + down.get(id).copied().unwrap_or(0))
                    .max()
                    .unwrap_or(1)
                    .max(1);
                if !active.contains(&ticket) || (t.via_quic && self.budget.voice_blocked()) {
                    0
                } else {
                    let rate = p.direct_kbps.min((p.direct_total_kbps / max).max(1));
                    if t.via_quic && self.budget.voice_active() {
                        rate.min(256)
                    } else {
                        rate
                    }
                }
            } else {
                0
            };
            if t.started.is_none() {
                if !direct && !self.budget.reason.is_empty() {
                    continue;
                }
                self.served.insert(
                    (t.route, t.up_id().unwrap_or(&t.receiver).to_owned()),
                    Instant::now(),
                );
                let checksum = t.route == Route::Upload
                    && self
                        .view
                        .users
                        .get(&t.card.sender)
                        .is_some_and(|u| u.r2_sha256);
                t.r2 = self.cloud.grant(&self.vault, t, checksum);
                if t.route == Route::Download
                    && t.r2.is_none()
                    && self
                        .vault
                        .records
                        .get(&t.card.file.id)
                        .is_some_and(|r| self.vault.cloud_only.contains(&r.blob))
                {
                    offline.push(ticket);
                    continue;
                }
                t.started = Some(Instant::now());
                self.guard
                    .file_grants
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                t.renew = Instant::now();
                t.rate = kbps;
                for id in t.participants() {
                    let u = &self.view.users[id];
                    let peer = direct.then(|| {
                        self.view.users[if id == t.card.sender {
                            &t.receiver
                        } else {
                            &t.card.sender
                        }]
                        .connection
                        .remote_address()
                    });
                    u.send(FileEvent::Start(Grant {
                        ticket,
                        card: t.card.clone(),
                        route: t.route,
                        receiver: t.receiver.clone(),
                        peer,
                        quic_only: self.quic_only,
                        r2: t.r2.as_ref().map(|o| o.url.clone()),
                        lease_secs: p.lease_secs,
                        kbps,
                    }));
                }
            } else if direct
                && (changed
                    || t.rate != kbps
                    || t.renew.elapsed() >= Duration::from_secs(u64::from(p.lease_secs / 3)))
            {
                t.renew = Instant::now();
                t.rate = kbps;
                t.tell(
                    &self.view,
                    FileEvent::Lease {
                        ticket,
                        seconds: p.lease_secs,
                        kbps,
                    },
                );
            }
        }
        if let Err(ticket) = self.budget.allocate(
            &mut self.tasks,
            &active,
            &self.vault,
            p,
            &mut self.user_window,
            &mut self.user_total,
        ) {
            overflow.push(ticket);
        }
        if self.last_summary.elapsed() >= Duration::from_secs(1) {
            let elapsed = self.last_summary.elapsed().as_secs_f64();
            self.last_summary = Instant::now();
            self.refresh_summary(elapsed);
        }
        for ticket in offline {
            self.end(ticket, "R2 暂不可用，此附件没有本地副本，请稍后重试", false);
        }
        for ticket in overflow {
            self.end(ticket, "当日额度用尽或账本不可写，请稍后重试", false);
        }
        self.guard.file_grants.store(
            self.tasks
                .iter()
                .any(|t| t.started.is_some() && t.job.is_none()),
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}
