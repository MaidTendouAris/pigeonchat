//! Device session shared by the desktop host and the headless executable.
pub mod cli;
mod http;
mod tools;
mod voice;
use anyhow::{Context, Result, bail, ensure};
use pigeon_client::{Link, LinkEvent, ProfileStore, SessionOptions, transfer::Transfers};
use pigeon_protocol::{
    bot::*,
    files::{Card, FileEvent},
    *,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Agent {
    pub name: String,
    pub digest: String,
    pub capabilities: u32,
    pub channels: Vec<i64>,
    #[serde(default)]
    pub tools: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub address: String,
    pub pin: String,
    pub label: String,
    pub port: u16,
    pub agents: Vec<Agent>,
    #[serde(default)]
    pub directory: Option<PathBuf>,
}
pub fn digest(text: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, text.as_bytes()))
}
pub fn profile_dir(name: &str) -> Result<PathBuf> {
    ensure!(
        !name.is_empty()
            && name.len() <= 80
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "配置档名仅支持字母、数字、短横线和下划线"
    );
    let base = std::env::var_os("PIGEONCHAT_PROFILE")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|p| p.join("PigeonChat")))
        .context("缺少本地数据目录")?;
    let dir = base.join("bots").join(name);
    prepare(&dir)?;
    Ok(dir)
}
pub fn prepare(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    ensure!(dir.symlink_metadata()?.is_dir(), "无效的配置档目录");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
fn save(dir: &Path, name: &str, body: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(body)?;
    f.persist(dir.join(name))?;
    Ok(())
}
impl Config {
    pub fn load(dir: &Path) -> Result<Self> {
        Ok(serde_json::from_slice(
            &fs::read(dir.join("bot.json")).context("请先完成桌面端配对")?,
        )?)
    }
    pub fn save(&self, dir: &Path) -> Result<()> {
        ensure!(self.port > 0 && self.pin.len() == 64, "无效端口或证书指纹");
        save(dir, "bot.json", &serde_json::to_vec_pretty(self)?)
    }
    pub fn issue(
        &mut self,
        name: &str,
        caps: u32,
        channels: Vec<i64>,
        tools: Vec<String>,
    ) -> Result<String> {
        ensure!(
            caps & !ALL == 0
                && channels.len() <= 128
                && tools.len() <= tools::TOOLS.len()
                && tools
                    .iter()
                    .all(|name| tools::TOOLS.iter().any(|t| t.0 == name)),
            "无效的工具名称或授权范围"
        );
        ensure!(
            !name.trim().is_empty() && name.len() < 64 && !name.chars().any(char::is_control),
            "Agent 名称无效"
        );
        ensure!(
            self.agents.len() < 16 || self.agents.iter().any(|a| a.name == name),
            "最多 16 个 Agent"
        );
        let key = format!("pc_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        self.agents.retain(|a| a.name != name);
        self.agents.push(Agent {
            name: name.to_owned(),
            digest: digest(&key),
            capabilities: caps & ALL,
            channels,
            tools,
        });
        Ok(key)
    }
    pub fn template(&self, client: &str) -> String {
        let url = format!("http://127.0.0.1:{}/mcp", self.port);
        match client {
     "Codex"=>format!("[mcp_servers.pigeonchat]\nurl = \"{url}\"\nbearer_token_env_var = \"PIGEONCHAT_MCP_TOKEN\""),
     "Claude Code"=>json!({"mcpServers":{"pigeonchat":{"type":"http","url":url,"headers":{"Authorization":"Bearer ${PIGEONCHAT_MCP_TOKEN}"}}}}).to_string(),
     _=>format!("Streamable HTTP POST {url}\nAuthorization: Bearer <PIGEONCHAT_MCP_TOKEN>")
    }
    }
}
fn log(dir: &Path, event: &str) {
    use std::io::Write;
    let path = dir.join("bot.log");
    if path.metadata().is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = fs::rename(&path, dir.join("previous.log"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {}", now(), event);
    }
}
fn now() -> u64 {
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
}
// Config::save replaces bot.json atomically, including from another CLI process.
// Check the file identity on authorization, but don't parse/read it per PCM frame.
#[derive(PartialEq, Eq)]
struct ConfigStamp {
    modified: std::time::SystemTime,
    created: Option<std::time::SystemTime>,
    size: u64,
    #[cfg(unix)]
    inode: u64,
}
impl ConfigStamp {
    fn read(path: &Path) -> Result<Self> {
        let meta = fs::metadata(path)?;
        Ok(Self {
            modified: meta.modified()?,
            created: meta.created().ok(),
            size: meta.len(),
            #[cfg(unix)]
            inode: std::os::unix::fs::MetadataExt::ino(&meta),
        })
    }
}
#[derive(Default)]
struct ConfigCache(Mutex<Option<(ConfigStamp, Arc<Config>)>>);
impl ConfigCache {
    fn get(&self, dir: &Path) -> Result<Arc<Config>> {
        let mut cached = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let path = dir.join("bot.json");
        let stamp = ConfigStamp::read(&path)?;
        if let Some((old, cfg)) = &*cached
            && *old == stamp
        {
            return Ok(cfg.clone());
        }
        let config = Arc::new(Config::load(dir)?);
        ensure!(
            ConfigStamp::read(&path)? == stamp,
            "configuration changed, retry"
        );
        *cached = Some((stamp, config.clone()));
        Ok(config)
    }
}

struct Subscription {
    id: Uuid,
    channels: Vec<i64>,
    events: Vec<String>,
    cursor: u64,
    generation: Uuid,
    start: u64,
}
struct Event {
    seq: u64,
    cap: u32,
    channel: Option<i64>,
    value: Value,
    bytes: usize,
}
#[derive(Default)]
struct Live {
    state: Option<Snapshot>,
    grant: Option<Grant>,
    generation: Uuid,
    events: VecDeque<Event>,
    bytes: usize,
    seq: u64,
    subscriptions: HashMap<String, Subscription>,
    transfers: Option<Transfers>,
    progress: HashMap<Uuid, (String, Value)>,
    progress_order: VecDeque<Uuid>,
    cards: HashMap<String, Vec<Card>>,
    published: VecDeque<i64>,
    last_agent: HashMap<String, u64>,
    taken: u64,
    audio: voice::Audio,
    reconnects: u64,
    peak: usize,
    rates: HashMap<String, (Instant, u32)>,
}
fn transfer_finished(v: &Value) -> bool {
    v["ended"] == true || v["failed"] == true || v["saved"] == true
}
impl Live {
    fn needs_check(&self) -> bool {
        !self.last_agent.is_empty() || !self.subscriptions.is_empty() || self.audio.active()
    }
    fn reset(&mut self) {
        self.events.clear();
        self.bytes = 0;
        self.generation = Uuid::new_v4();
        self.cards.clear();
        self.progress.clear();
        self.progress_order.clear();
        self.audio.clear();
    }
    // Evict the oldest completed transfer. Never evict a live cancel handle.
    fn reserve_transfer(&mut self) -> Result<()> {
        if self.progress.len() >= 128 {
            let i = self
                .progress_order
                .iter()
                .position(|id| {
                    self.progress
                        .get(id)
                        .is_some_and(|(_, v)| transfer_finished(v))
                })
                .context("too many active transfers")?;
            let id = self.progress_order.remove(i).unwrap();
            self.progress.remove(&id);
        }
        Ok(())
    }
    fn push(&mut self, kind: &str, channel: Option<i64>, cap: u32, mut value: Value) {
        self.seq += 1;
        value["event"] = json!(kind);
        value["event_id"] = json!(format!("{}:{}", self.generation, self.seq));
        if let Some(c) = channel {
            value["channel_id"] = json!(c)
        }
        let bytes = value.to_string().len();
        self.events.push_back(Event {
            seq: self.seq,
            cap,
            channel,
            value,
            bytes,
        });
        self.bytes += bytes;
        self.peak = self.peak.max(self.events.len().min(512));
        while self.bytes > 1024 * 1024 || self.events.len() > 512 {
            self.bytes -= self.events.pop_front().unwrap().bytes;
        }
    }
    fn snapshot(&mut self, new: Snapshot) {
        if let Some(old) = self.state.take() {
            if old.epoch != new.epoch || old.room != new.room {
                self.audio.clear();
            }
            let channel = |s: &Snapshot| {
                s.channels
                    .iter()
                    .map(|v| {
                        (
                            v.channel.id,
                            (
                                v.channel.name.clone(),
                                v.can_join,
                                v.can_chat,
                                v.channel.text_only,
                                v.can_speak,
                            ),
                        )
                    })
                    .collect::<HashMap<_, _>>()
            };
            let prev = channel(&old);
            let next = channel(&new);
            if prev.iter().any(|(k, (_, j, c, t, sp))| {
                next.get(k)
                    .is_none_or(|(_, nj, nc, nt, nsp)| j != nj || c != nc || t != nt || sp != nsp)
            }) || old.chat.revision != new.chat.revision
            {
                self.reset();
                self.push("permissions.changed", None, 0, json!({}));
            }
            for (k, v) in &next {
                if prev.get(k) != Some(v) {
                    self.push(
                        if prev.contains_key(k) {
                            "channel.updated"
                        } else {
                            "channel.created"
                        },
                        Some(*k),
                        FEED,
                        json!({"name":v.0}),
                    );
                }
            }
            for k in prev.keys().filter(|k| !next.contains_key(k)) {
                self.push("channel.deleted", Some(*k), FEED, json!({}));
            }
            let old_members: HashMap<_, _> = old.members.iter().map(|m| (&m.id, m)).collect();
            let new_members: HashSet<_> = new.members.iter().map(|m| &m.id).collect();
            for m in new.members.iter().filter(|m| !is_bot(&m.id)) {
                let previous = old_members.get(&m.id);
                let data = json!({"member":m.id,"name":m.name});
                if previous.is_none() {
                    self.push("member.online", m.room, FEED, data.clone());
                }
                if previous.is_some_and(|p| p.role != m.role) {
                    self.push("member.role_changed", m.room, FEED, data.clone());
                }
                let from = previous.and_then(|p| p.room);
                if from != m.room {
                    if from.is_some() {
                        self.push("voice.left", from, FEED, data.clone());
                    }
                    if m.room.is_some() {
                        self.push("voice.joined", m.room, FEED, data);
                    }
                }
            }
            for m in old
                .members
                .iter()
                .filter(|m| !new_members.contains(&m.id) && !is_bot(&m.id))
            {
                self.push(
                    "member.offline",
                    m.room,
                    FEED,
                    json!({"member":m.id,"name":m.name}),
                );
            }
            if old.tools.as_ref().map(|t| &t.announcement)
                != new.tools.as_ref().map(|t| &t.announcement)
            {
                self.push("server.notice_updated", None, FEED, json!({}));
            }
        } else {
            if self.reconnects == 0 {
                self.reset();
            }
            self.push("server.connected", None, 0, json!({}));
        }
        self.state = Some(new);
    }
    fn handle(&mut self, frame: &ServerFrame) {
        match frame {
            ServerFrame::Bot { notice } => match notice.as_ref() {
                Notice::Access(g) => {
                    if self.grant.is_some() {
                        self.reset();
                        self.push("permissions.changed", None, 0, json!({}));
                    }
                    self.grant = Some(g.clone());
                }
                Notice::MemberJoined { member, name } => self.push(
                    "member.joined",
                    None,
                    FEED,
                    json!({"member":member,"name":name}),
                ),
                Notice::SpeakerRevoked => self.audio.revoke_input(),
                Notice::Post { event, message: m } if !is_bot(&m.sender) => {
                    if event == "message.edited" {
                        self.forget(m.id)
                    }
                    self.push(event,Some(m.channel),if event=="message.mentioned"{0}else{FEED},json!({"message_id":m.id,"text":m.text,"sender":{"id":m.sender,"name":m.name,"bot":false}}));
                }
                // Older 0.6 servers also echo recalls of posts we just published.
                Notice::Published { id, .. } => {
                    if self.published.len() >= 512 {
                        self.published.pop_front();
                    }
                    self.published.push_back(*id);
                }
                Notice::Recall { channel, id } => {
                    self.forget(*id);
                    if self.published.contains(id) {
                        return;
                    }
                    self.push(
                        "message.recalled",
                        Some(*channel),
                        FEED,
                        json!({"message_id":id}),
                    );
                }
                _ => {}
            },
            ServerFrame::Snapshot { state } => self.snapshot(state.clone()),
            ServerFrame::Files { event } => match event.as_ref() {
                FileEvent::Published(c) => self.push(
                    "attachment.created",
                    c.file.target.room(),
                    FILES | FEED,
                    json!({"file":c.file}),
                ),
                FileEvent::State {
                    ticket,
                    id,
                    ended,
                    success,
                    ..
                } => {
                    if let Some((_, v)) = self.progress.get_mut(id) {
                        v["ticket"] = json!(ticket);
                        v["ended"] = json!(ended);
                        v["success"] = json!(success);
                        if *ended {
                            let room = v["channel_id"].as_i64();
                            self.push(
                                "transfer.completed",
                                room,
                                FILES,
                                json!({"id":id,"success":success}),
                            );
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    fn forget(&mut self, id: i64) {
        self.events
            .retain(|e| e.value["message_id"].as_i64() != Some(id));
        self.bytes = self.events.iter().map(|e| e.bytes).sum();
    }
}
struct Shared {
    dir: PathBuf,
    port: u16,
    probe: Option<String>,
    config: ConfigCache,
    live: Mutex<Live>,
    link: Link,
    frames: broadcast::Sender<Arc<ServerFrame>>,
    gate: tokio::sync::Mutex<()>,
    notify: watch::Sender<u64>,
}
impl Shared {
    fn read(&self) -> std::sync::MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn status(&self) -> String {
        let live = self.read();
        format!(
            "community={} mcp=127.0.0.1:{} agents_recent={} last_event_read={} queue={} peak={} reconnects={} room={:?} listening={}",
            if live.state.is_some() && live.grant.is_some() {
                "online"
            } else {
                "waiting"
            },
            self.port,
            live.last_agent
                .values()
                .filter(|&&t| now().saturating_sub(t) < 120)
                .count(),
            live.taken,
            live.events.len(),
            live.peak,
            live.reconnects,
            live.state.as_ref().and_then(|s| s.room),
            live.audio.input.is_some()
        )
    }
    fn subscribed_channels(&self) -> Vec<i64> {
        let live = self.read();
        live.grant
            .iter()
            .flat_map(|g| &g.channels)
            .copied()
            .filter(|c| live.subscriptions.values().any(|s| s.channels.contains(c)))
            .collect()
    }
    fn resubscribe(&self) {
        self.link.request(
            Uuid::new_v4(),
            Request::Subscribe {
                channels: self.subscribed_channels(),
            }
            .into(),
        );
    }
}
/// Read-only loopback smoke test. Never follow a redirect with a local secret.
pub async fn probe(port: u16, key: String) -> Result<String> {
    let response=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(4)).build()?
   .post(format!("http://127.0.0.1:{port}/mcp")).header("content-type","application/json").bearer_auth(key)
   .body(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_self","arguments":{}}}).to_string()).send().await?.error_for_status()?;
    ensure!(
        response.content_length().unwrap_or(u64::MAX) < 32768,
        "unexpected response"
    );
    let response: Value = serde_json::from_slice(&response.bytes().await?)?;
    let result = &response["result"];
    ensure!(
        result["isError"] == false,
        "请检查社区连接、Agent 权限和凭据"
    );
    let msg: Value = serde_json::from_str(
        result["content"][0]["text"]
            .as_str()
            .context("invalid response")?,
    )?;
    Ok(format!(
        "MCP 已连接 · {} [BOT] · {} 个频道",
        msg["bot"]["name"].as_str().context("missing name")?,
        msg["channels"]
            .as_array()
            .context("missing channels")?
            .len()
    ))
}
pub async fn run(dir: PathBuf, code: Option<String>) -> Result<()> {
    run_with_password(dir, code, None, None).await
}
pub async fn run_with_password(
    dir: PathBuf,
    code: Option<String>,
    password: Option<String>,
    probe: Option<String>,
) -> Result<()> {
    let config = Config::load(&dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("run.lock"))?;
    lock.try_lock().context("此配置已经在运行")?;
    let store = ProfileStore::open(dir.clone())?;
    let password = if password.is_some() {
        password
    } else if let Some(root) = std::env::var_os("CREDENTIALS_DIRECTORY") {
        Some(
            fs::read_to_string(PathBuf::from(root).join("server-password"))?
                .trim_end()
                .into(),
        )
    } else {
        store.server_passwords()?.remove(&config.address)
    };
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", config.port))
        .await
        .context("MCP 端口已占用")?;
    let code_is_pair = code.is_some();
    let mut link = Link::start(
        &tokio::runtime::Handle::current(),
        config.address,
        config.label,
        store.identity()?.device(code),
        Some(config.pin),
        true,
        SessionOptions {
            password,
            ..Default::default()
        },
    );
    let audio = link.take_incoming_audio().unwrap();
    let mut events = std::mem::replace(&mut link.events, tokio::sync::mpsc::channel(1).1);
    let shared = Arc::new(Shared {
        dir,
        port: config.port,
        probe,
        config: Default::default(),
        live: Default::default(),
        gate: Default::default(),
        frames: broadcast::channel(64).0,
        notify: watch::channel(0).0,
        link,
    });
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    let mut paired = code_is_pair;
    let mut sweep = tokio::time::interval(Duration::from_secs(1));
    let mut web = std::pin::pin!(http::listen(listener, &shared));
    let mut media = std::pin::pin!(voice::pump(&shared, audio));
    let mut media_open = true;
    log(&shared.dir, "starting");
    loop {
        tokio::select! {
         result=&mut web=>return result,
         _=&mut media,if media_open=>media_open=false,
         _=sweep.tick()=>{
           if shared.read().needs_check(){
             let config=shared.config.get(&shared.dir);
             let valid=|key:&String|config.as_ref().is_ok_and(|cfg|cfg.agents.iter().any(|a|&a.digest==key));
             let (removed,input)={
                 let mut l=shared.read();
                 let n=l.subscriptions.len();
                 l.subscriptions.retain(|k,_|valid(k));
                 l.rates.retain(|k,_|valid(k));
                 l.cards.retain(|k,_|valid(k));
                 l.last_agent.retain(|k,t|valid(k)&&now().saturating_sub(*t)<120);
                 let input=l.audio.expire(&valid);
                 (n!=l.subscriptions.len(),input)
             };
             if removed{shared.resubscribe();shared.notify.send_modify(|v|*v+=1);}
             if input{shared.link.request(Uuid::new_v4(),Request::Listen(false).into());}
           }
         }
         _=tick.tick()=>{let _=save(&shared.dir,"status",shared.status().as_bytes());}
         event=events.recv()=>match event.context("连接已终止")?{
          LinkEvent::Online(state,_)=>{shared.read().snapshot(state);log(&shared.dir,"online");}
          LinkEvent::Reconnecting(_)=>{let mut l=shared.read();l.reconnects+=1;l.reset();l.state=None;l.grant=None;l.transfers=None;l.push("server.disconnected",None,0,json!({}));shared.notify.send_modify(|v|*v+=1);log(&shared.dir,"reconnecting");}
          LinkEvent::Files(control)=>shared.read().transfers=Some(control),
          LinkEvent::Progress(p)=>{if let Some((_,v))=shared.read().progress.get_mut(&p.id){v["ticket"]=json!(p.ticket);v["bytes"]=json!(p.bytes);v["saved"]=json!(p.saved);v["failed"]=json!(p.error.is_some());}}
          LinkEvent::Control(frame)=>{
             let removed={let mut l=shared.read();let capture=l.audio.input.is_some();l.handle(&frame);capture&&l.audio.input.is_none()};
             if removed{shared.link.request(Uuid::new_v4(),Request::Listen(false).into());}
             if matches!(&frame,ServerFrame::Bot{notice} if matches!(**notice,Notice::Access(_))){
               shared.resubscribe();
               if paired{
                 paired=false;
                 let name=shared.read().grant.as_ref().map(|g|g.name.clone()).unwrap_or_default();
                 println!("已配对 · {name} [BOT] · 社区已连接。请在另一个终端生成 Agent 凭据。");
               }
               let _=save(&shared.dir,"status",shared.status().as_bytes());
             }
             let _=shared.frames.send(Arc::new(frame));
             shared.notify.send_modify(|v|*v+=1);
          }
          LinkEvent::Closed(reason)=>{log(&shared.dir,"closed");bail!("{reason}")}
          LinkEvent::PinMismatch{..}|LinkEvent::TrustRequired{..}=>bail!("社区证书变化，请重新核对指纹"),
          _=>{}
         }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_server_recall_echo_is_suppressed() {
        let mut live = Live::default();
        for notice in [
            Notice::Published {
                request: Uuid::new_v4(),
                id: 22,
            },
            Notice::Recall { channel: 1, id: 22 },
            Notice::Recall { channel: 1, id: 23 },
        ] {
            live.handle(&ServerFrame::Bot {
                notice: Box::new(notice),
            });
        }
        assert_eq!(live.events.len(), 1);
        assert_eq!(live.events[0].value["message_id"], 23);
    }
    #[test]
    fn transfer_limit_preserves_live_handles_and_evicts_oldest_finished() {
        let mut live = Live::default();
        for n in 1..=128 {
            let id = Uuid::from_u128(n);
            live.progress_order.push_back(id);
            live.progress.insert(id, ("agent".into(), json!({})));
        }
        assert!(live.reserve_transfer().is_err());
        for n in [45, 3] {
            live.progress.get_mut(&Uuid::from_u128(n)).unwrap().1["ended"] = json!(true);
        }
        live.reserve_transfer().unwrap();
        assert_eq!(live.progress.len(), 127);
        assert!(!live.progress.contains_key(&Uuid::from_u128(3)));
        assert_eq!(live.progress_order[0], Uuid::from_u128(1));
    }
    #[test]
    fn bounded_events_forget_recalls_and_invalidate_cursors() {
        let mut live = Live::default();
        live.reset();
        let generation = live.generation;
        for id in 1..=550 {
            live.push("message.created", Some(2), FEED, json!({"message_id":id}));
        }
        assert_eq!(live.events.len(), 512);
        assert_eq!(live.events.front().unwrap().seq, 39);
        live.forget(550);
        assert_eq!(live.events.len(), 511);
        for _ in 0..20 {
            live.push(
                "message.created",
                Some(2),
                FEED,
                json!({"text":"x".repeat(64000)}),
            );
        }
        assert!(live.bytes <= 1024 * 1024 && live.events.len() < 20);
        live.reset();
        assert!(live.events.is_empty() && live.bytes == 0 && live.generation != generation);
    }
    #[test]
    fn restricted_tokens_are_hashed_and_templates_do_not_contain_them() {
        let root = tempfile::tempdir().unwrap();
        let mut c = Config {
            address: "localhost".into(),
            pin: "1".repeat(64),
            label: "Test".into(),
            port: 32580,
            agents: vec![],
            directory: None,
        };
        let token = c
            .issue("one", ALL, vec![2], vec!["get_self".into()])
            .unwrap();
        c.save(root.path()).unwrap();
        let cache = ConfigCache::default();
        let first = cache.get(root.path()).unwrap();
        assert!(Arc::ptr_eq(&first, &cache.get(root.path()).unwrap()));
        assert_eq!(tools::list(&c.agents[0]).len(), 1);
        for name in ["Codex", "Claude Code", "Generic"] {
            assert!(!c.template(name).contains(&token));
        }
        assert!(
            !fs::read_to_string(root.path().join("bot.json"))
                .unwrap()
                .contains(&token)
        );
        c.issue("one", CHAT, vec![], vec![]).unwrap();
        assert_eq!(c.agents.len(), 1);
        assert_ne!(c.agents[0].digest, digest(&token));
        c.save(root.path()).unwrap();
        let next = cache.get(root.path()).unwrap();
        assert_eq!(next.agents, c.agents);
        assert!(!Arc::ptr_eq(&first, &next));
        fs::remove_file(root.path().join("bot.json")).unwrap();
        assert!(cache.get(root.path()).is_err());
    }
}
