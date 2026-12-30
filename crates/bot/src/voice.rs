use super::*;
use bytes::Bytes;
use opus::{Application, Channels, Decoder, Encoder};
const SAMPLES: usize = 960;
const MAX_FRAMES: usize = 12;
#[derive(Debug)]
pub(super) enum Busy {
    Playback,
    Queue,
}
impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Playback => "play_audio in progress",
            Self::Queue => "PCM queue full",
        })
    }
}
impl std::error::Error for Busy {}
pub(super) struct Stream {
    key: String,
    id: String,
    frames: VecDeque<(u64, Bytes)>,
    last: Instant,
}
impl Stream {
    fn new(a: &Agent) -> Self {
        Self {
            key: a.digest.clone(),
            id: Uuid::new_v4().to_string(),
            frames: VecDeque::new(),
            last: Instant::now(),
        }
    }
    fn push(&mut self, speaker: u64, data: Bytes) {
        if self.frames.len() >= MAX_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back((speaker, data));
    }
}
#[derive(Default)]
pub(super) struct Audio {
    pub(super) input: Option<Stream>,
    output: Option<Stream>,
    file: Bytes,
    decoders: HashMap<u64, Decoder>,
    pub(super) speaking: HashMap<u64, Instant>,
    encoder: Option<Encoder>,
    sequence: u32,
}
impl Audio {
    pub(super) fn revoke_input(&mut self) {
        self.input = None;
        self.speaking.clear();
        self.decoders.clear();
    }
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
    pub(super) fn expire(&mut self, valid: &impl Fn(&String) -> bool) -> bool {
        let revoke = self
            .input
            .as_ref()
            .is_some_and(|stream| !valid(&stream.key));
        if revoke {
            self.revoke_input();
        }
        if self
            .output
            .as_ref()
            .is_some_and(|stream| !valid(&stream.key))
        {
            self.output = None;
            self.encoder = None;
            self.file = Bytes::new();
        }
        revoke
    }
    pub(super) fn active(&self) -> bool {
        self.input.is_some() || self.output.is_some()
    }
    fn capture(&mut self, v: &Voice) -> Result<bool> {
        let Some(input) = self.input.as_mut() else {
            return Ok(false);
        };
        if self.decoders.len() >= 64 && !self.decoders.contains_key(&v.speaker) {
            return Ok(false);
        }
        let decoder = match self.decoders.entry(v.speaker) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(Decoder::new(48000, Channels::Mono)?)
            }
        };
        let mut samples = [0i16; SAMPLES];
        decoder.decode(&v.opus, &mut samples, false)?;
        input.push(
            v.speaker,
            Bytes::from(
                samples
                    .iter()
                    .flat_map(|s| s.to_le_bytes())
                    .collect::<Vec<_>>(),
            ),
        );
        Ok(self.speaking.insert(v.speaker, Instant::now()).is_none())
    }
    fn encode(&mut self, epoch: u64, kbps: u16) -> Result<Option<Voice>> {
        let Some(output) = self.output.as_mut() else {
            return Ok(None);
        };
        let bytes = if !self.file.is_empty() {
            self.file.split_to(self.file.len().min(SAMPLES * 2))
        } else if let Some((_, b)) = output.frames.pop_front() {
            b
        } else {
            return Ok(None);
        };
        let mut samples = [0i16; SAMPLES];
        for (n, p) in bytes.as_chunks::<2>().0.iter().enumerate() {
            samples[n] = i16::from_le_bytes([p[0], p[1]]);
        }
        if self.encoder.is_none() {
            let mut e = Encoder::new(48000, Channels::Mono, Application::Voip)?;
            e.set_bitrate(opus::Bitrate::Bits(kbps as i32 * 1000))?;
            self.encoder = Some(e);
        }
        let opus = self.encoder.as_mut().unwrap().encode_vec(&samples, 1200)?;
        self.sequence = self.sequence.wrapping_add(1);
        Ok(Some(Voice {
            epoch,
            speaker: 0,
            sequence: self.sequence,
            opus: opus.into(),
        }))
    }
}
fn wav(data: Bytes) -> Result<Bytes> {
    ensure!(
        data.len() >= 44 && &data[..4] == b"RIFF" && &data[8..12] == b"WAVE",
        "expected PCM WAV"
    );
    let mut fmt = false;
    let mut i = 12;
    while i + 8 <= data.len() {
        let key = &data[i..i + 4];
        let size = u32::from_le_bytes(data[i + 4..i + 8].try_into()?) as usize;
        i += 8;
        ensure!(size <= data.len() - i, "invalid WAV");
        if key == b"fmt " && size >= 16 {
            fmt = data[i..i + 8] == [1, 0, 1, 0, 128, 187, 0, 0] && data[i + 14..i + 16] == [16, 0];
        } else if key == b"data" && fmt && size > 0 && size.is_multiple_of(2) {
            return Ok(data.slice(i..i + size));
        }
        i += size + size % 2;
    }
    bail!("expected 48 kHz mono PCM16 WAV")
}
impl Shared {
    pub(super) async fn audio_tool(&self, a: &Agent, n: &str, v: &Value) -> Result<Value> {
        let input = n == "open_audio_input";
        let data = if n == "play_audio" {
            let path = self.path(v["filename"].as_str().context("filename")?, true)?;
            ensure!(
                path.metadata()?.len() <= 16 * 1024 * 1024,
                "audio over 16 MiB"
            );
            Some(wav(tokio::fs::read(path).await?.into())?)
        } else {
            None
        };
        let old_epoch = self.read().state.as_ref().context("offline")?.epoch;
        if input {
            ensure!(self.read().audio.input.is_none(), "input busy");
            self.send(Request::Listen(true)).await?;
        }
        let mut l = self.read();
        let s = l.state.as_ref().context("offline")?;
        ensure!(
            s.epoch == old_epoch && s.room.is_some_and(|c| a.channels.contains(&c)),
            "room changed"
        );
        let audio = &mut l.audio;
        let matches = |stream: &Stream| stream.key == a.digest && v["stream_id"] == stream.id;
        if n == "close_audio_stream" && audio.input.as_ref().is_some_and(matches) {
            audio.input = None;
            audio.speaking.clear();
            audio.decoders.clear();
            self.link
                .request(Uuid::new_v4(), Request::Listen(false).into());
            return Ok(json!({"closed":true}));
        }
        if matches!(n, "close_audio_stream" | "stop_audio") {
            ensure!(
                audio
                    .output
                    .as_ref()
                    .is_some_and(|s| s.key == a.digest && (n == "stop_audio" || matches(s))),
                "invalid stream"
            );
            audio.output = None;
            audio.file = Bytes::new();
            audio.encoder = None;
            return Ok(json!({"stopped":true}));
        }
        let stream = Stream::new(a);
        let mut id = stream.id.clone();
        if input {
            audio.input = Some(stream)
        } else {
            ensure!(
                audio.output.as_ref().is_none_or(|o| o.key == a.digest),
                "output busy"
            );
            ensure!(audio.file.is_empty(), Busy::Playback);
            if let Some(output) = &mut audio.output {
                ensure!(output.frames.is_empty(), Busy::Queue);
                id.clone_from(&output.id);
                output.last = Instant::now();
            } else {
                audio.output = Some(stream);
            }
            audio.file = data.unwrap_or_default();
        }
        self.notify.send_modify(|v| *v += 1);
        Ok(
            json!({"stream_id":id,"path":"/audio","method":"POST","header":"X-Pigeon-Stream","format":"s16le","sample_rate":48000,"channels":1,"frame_ms":20,"frame_bytes":1920}),
        )
    }
    pub(super) fn pcm(&self, key: &str, id: &str, data: Bytes) -> Result<(u64, Bytes)> {
        let a = self.authorize(key)?;
        let mut l = self.read();
        ensure!(
            l.state
                .as_ref()
                .and_then(|s| s.room)
                .is_some_and(|r| a.channels.contains(&r)),
            "room changed"
        );
        let same = |s: &&mut Stream| s.key == key && s.id == id;
        if let Some(stream) = l.audio.input.as_mut().filter(same) {
            tools::check(&a, "open_audio_input")?;
            ensure!(data.is_empty(), "input requires an empty body");
            stream.last = Instant::now();
            return Ok(stream.frames.pop_front().unwrap_or_default());
        }
        let audio = &mut l.audio;
        let stream = audio
            .output
            .as_mut()
            .filter(same)
            .context("invalid stream")?;
        tools::check(&a, "open_audio_output")?;
        ensure!(data.len() == SAMPLES * 2, "need 1920 bytes");
        ensure!(audio.file.is_empty(), Busy::Playback);
        ensure!(stream.frames.len() < MAX_FRAMES, Busy::Queue);
        stream.last = Instant::now();
        stream.push(0, data);
        Ok((0, Bytes::new()))
    }
}
pub(super) async fn pump(s: &Shared, mut rx: tokio::sync::mpsc::Receiver<Voice>) {
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut change = s.notify.subscribe();
    loop {
        let active = s.read().audio.active();
        tokio::select! {
         _=change.changed(),if !active=>{},
         frame=rx.recv()=>{
            let Some(v)=frame else{return};
            let mut l=s.read();
            if let Some(room)=l.state.as_ref().filter(|snap|snap.epoch==v.epoch).and_then(|snap|snap.room)
              && l.audio.capture(&v).unwrap_or_default(){
               l.push("voice.speaking_started",Some(room),VOICE|LISTEN,json!({"speaker":v.speaker}));
               s.notify.send_modify(|v|*v+=1);
            }
         },
         _=tick.tick(),if active=>{
           let mut l=s.read();
           let Some((epoch,room,kbps))=l.state.as_ref().map(|v|(v.epoch,v.room,v.channels.iter().find(|c|Some(c.channel.id)==v.room).and_then(|c|c.channel.voice_kbps).unwrap_or(24)))else{continue};
           if let Ok(Some(v))=l.audio.encode(epoch,kbps){let _=s.link.outgoing_audio.try_send(v);}
           if l.audio.file.is_empty()&&l.audio.output.as_ref().is_some_and(|x|x.last.elapsed().as_secs()>30){l.audio.output=None;l.audio.encoder=None;}
           if l.audio.input.as_ref().is_some_and(|x|x.last.elapsed().as_secs()>30){
             l.audio.revoke_input();s.link.request(Uuid::new_v4(),Request::Listen(false).into());
           }
           let done=l.audio.speaking.iter().filter(|(_,t)|t.elapsed()>Duration::from_millis(350)).map(|(id,_)|*id).collect::<Vec<_>>();
           for id in done{l.audio.speaking.remove(&id);l.push("voice.speaking_stopped",room,VOICE|LISTEN,json!({"speaker":id}));s.notify.send_modify(|v|*v+=1);}
         }
        }
    }
}
