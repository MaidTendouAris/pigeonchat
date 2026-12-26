//! GPUI drives this from the existing workspace update. Never draw on the audio thread.
mod native;
pub(crate) mod options;
pub(crate) mod permissions;
use options::{Extra, Options};
mod performance;
#[cfg(test)]
mod tests;

use crate::workspace::{Workspace, key_name};
use native::{Display, Target};
use pigeon_client::{OverlayPreferences, VoiceMode};
use std::time::{Duration, Instant};

const MESSAGE_LIFETIME: Duration = Duration::from_secs(6);
const MAX_MESSAGES: usize = 3;
const MAX_SPEAKERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Channel,
    Notice,
}

struct Message {
    kind: Kind,
    name: String,
    text: Option<String>,
    expires: Instant,
}

#[derive(Debug, PartialEq, Eq)]
struct Speaker {
    name: String,
    whisper: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Voice {
    channel: String,
    status: String,
    tone: Tone,
    speakers: Vec<Speaker>,
    more: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Tone {
    Ready,
    Live,
    Whisper,
    Muted,
}

// All player-provided strings occupy one bounded line. Drop bidi overrides,
// NUL and other controls before handing them to the platform text layout.
fn line(s: &str) -> String {
    s.trim()
        .chars()
        .take(128)
        .map(|c| match c {
            '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

impl Workspace {
    pub(crate) fn check_overlay_sensors(&mut self, cx: &mut gpui_kit::Context<Self>) {
        if self.overlay.checking_sensors {
            return;
        }
        self.overlay.checking_sensors = true;
        self.overlay.readings = None;
        let job = self.runtime.spawn_blocking(performance::check_sensors);
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |this, cx| {
                this.overlay.checking_sensors = false;
                this.overlay.readings = Some(match result {
                    Ok(load) => {
                        let number =
                            |v: Option<u32>| v.map_or_else(|| "—".to_owned(), |n| n.to_string());
                        format!(
                            "CPU  {} °C  ·  {} MHz  ·  {} W     GPU  {} °C  ·  {} MHz  ·  {} W",
                            number(load.cpu_temp.map(u32::from)),
                            number(load.cpu_mhz),
                            number(load.cpu_w),
                            number(load.gpu_temp.map(u32::from)),
                            number(load.gpu_mhz),
                            number(load.gpu_w)
                        )
                    }
                    Err(_) => crate::i18n::tr("采集不可用").into(),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn overlay_voice(&self) -> Option<Voice> {
        let state = self.snapshot.as_ref()?;
        let hide_idle = self.profile.preferences.overlay.auto_hide_voice;
        let speaking = !hide_idle || self.status.microphone_active;
        if hide_idle && (self.deafened || (!speaking && self.status.audible_speakers.is_empty())) {
            return None;
        }
        let room = self.channel(state.room?)?;
        let me = self.me()?;
        let (status, tone) = if self.deafened {
            (crate::i18n::tr("耳机静音").into(), Tone::Muted)
        } else if me.server_muted {
            (crate::i18n::tr("服务端禁麦").into(), Tone::Muted)
        } else if self.mic_muted {
            (crate::i18n::tr("麦克风关闭").into(), Tone::Muted)
        } else if !room.can_speak {
            (crate::i18n::tr("仅收听").into(), Tone::Muted)
        } else if self.status.input_error.is_some() {
            (crate::i18n::tr("麦克风异常").into(), Tone::Muted)
        } else if speaking && self.status.whispering {
            (crate::i18n::tr("正在喊话").into(), Tone::Whisper)
        } else if speaking && self.status.transmitting {
            (crate::i18n::tr("正在发言").into(), Tone::Live)
        } else if self.status.output_error.is_some() {
            (crate::i18n::tr("播放异常").into(), Tone::Muted)
        } else {
            let label = match self.profile.preferences.voice_mode {
                VoiceMode::PushToTalk => localized!("按住 {}", "Hold {}", key_name(self.key())),
                VoiceMode::VoiceActivation => crate::i18n::tr("语音激活").into(),
                VoiceMode::Continuous => crate::i18n::tr("持续传输").into(),
            };
            (label, Tone::Ready)
        };
        let mut voice = Voice {
            channel: line(&room.channel.name),
            status,
            tone,
            speakers: Vec::new(),
            more: 0,
        };
        if self.deafened {
            return Some(voice);
        }
        let speakers = if hide_idle {
            &self.status.audible_speakers
        } else {
            &self.status.speakers
        };
        for member in &state.members {
            let whisper = self.status.incoming_whispers.contains(&member.voice_id);
            if member.id == state.me
                || member.server_muted
                || member.deafened
                || member.mic_muted
                || !(whisper || member.room == state.room)
                || !(speakers.contains(&member.voice_id) || (whisper && !hide_idle))
                || self.locally_muted(&member.id)
            {
                continue;
            }
            if voice.speakers.len() < MAX_SPEAKERS {
                voice.speakers.push(Speaker {
                    name: line(&member.name),
                    whisper,
                });
            } else {
                voice.more += 1;
            }
        }
        if hide_idle
            && voice.speakers.is_empty()
            && !matches!(voice.tone, Tone::Live | Tone::Whisper)
        {
            return None;
        }
        Some(voice)
    }

    pub(crate) fn present_overlay(&mut self) -> anyhow::Result<()> {
        let Some(session) = &self.overlay.session else {
            return Ok(());
        };
        let voice = if session.voice_dirty && session.prefs.voice {
            if session.preview {
                Some(Voice {
                    channel: crate::i18n::tr("小队语音").into(),
                    status: crate::i18n::tr("按住 F8").into(),
                    tone: Tone::Ready,
                    speakers: vec![
                        Speaker {
                            name: crate::i18n::tr("云雀").into(),
                            whisper: false,
                        },
                        Speaker {
                            name: "Pilot".into(),
                            whisper: true,
                        },
                    ],
                    more: 0,
                })
            } else {
                self.overlay_voice()
            }
        } else {
            None
        };
        if let Some(session) = &mut self.overlay.session {
            session.performance.update(self.network);
            session.present(voice)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Overlay {
    pub(crate) options: Options,
    pub(crate) checking_sensors: bool,
    pub(crate) readings: Option<String>,
    probe: native::Probe,
    session: Option<Session>,
    sampler: Option<performance::Sampler>,
    next_probe: Option<Instant>,
    retry_at: Option<Instant>,
    preview_until: Option<Instant>,
}

impl Overlay {
    pub(crate) fn stop(&mut self) {
        self.session = None;
        self.preview_until = None;
        self.next_probe = None;
        self.retry_at = None;
    }

    pub(crate) fn preview(&mut self) {
        self.stop();
        self.preview_until = Some(Instant::now() + Duration::from_secs(5));
    }

    pub(crate) fn offline_interval_ms(&self) -> u64 {
        match &self.session {
            Some(s) if s.fade.transition.is_some() => 16,
            Some(s) if s.performance.animating() => performance::PLOT_TICK.as_millis() as u64,
            _ => 60,
        }
    }

    pub(crate) fn settings_changed(&mut self, prefs: OverlayPreferences) {
        if self.preview_until.is_some()
            && (prefs.voice || prefs.messages || self.options.extra.enabled(prefs))
        {
            self.preview();
        } else {
            self.stop();
        }
    }

    pub(crate) fn resize_preview(&mut self) {
        if self.preview_until.is_some() {
            let now = Instant::now();
            self.preview_until = Some(now + Duration::from_secs(5));
            self.next_probe = None;
            if let Some(session) = &mut self.session {
                for m in &mut session.messages {
                    m.expires = now + MESSAGE_LIFETIME;
                }
            }
        }
    }

    pub(crate) fn adjust_preview(&mut self, transparency: u8) {
        if let Some(session) = &mut self.session
            && session.preview
            && session.prefs.background_transparency != transparency
        {
            let now = Instant::now();
            self.preview_until = Some(now + Duration::from_secs(5));
            session.prefs.background_transparency = transparency;
            session.voice_dirty = true;
            session.last_voice = None;
            session.messages_dirty = true;
            session.performance.refresh();
            for message in &mut session.messages {
                message.expires = now + MESSAGE_LIFETIME;
            }
        }
    }

    pub(crate) fn suspend(&mut self) {
        self.stop();
        self.retry_at = Some(Instant::now() + Duration::from_secs(10));
    }

    pub(crate) fn prepare(&mut self, prefs: OverlayPreferences, active: bool, events: bool) {
        if self.preview_until.is_none()
            && (!prefs.enabled
                || !active
                || !(prefs.voice || prefs.messages || self.options.extra.enabled(prefs)))
        {
            if self.session.is_some() || self.next_probe.is_some() {
                self.stop();
            }
            return;
        }
        let now = Instant::now();
        let preview = self.preview_until.is_some();
        if self.preview_until.is_some_and(|until| now >= until) {
            self.stop();
            return;
        }
        if let Some(until) = self.preview_until
            && until.saturating_duration_since(now)
                <= IDLE_HOLD + FADE_OUT + Duration::from_millis(100)
            && let Some(session) = &mut self.session
            && session.prefs.auto_hide_voice
        {
            session.fade.target(false, now, true);
        }
        // Probe before draining a control batch so messages cannot cross an Alt+Tab.
        if self.retry_at.is_some_and(|until| now < until)
            || (self.next_probe.is_some_and(|next| now < next) && !events)
        {
            return;
        }
        self.retry_at = None;
        let target = Target::foreground(preview, &mut self.probe, &self.options, prefs);
        if preview && target.is_none() {
            self.stop();
            return;
        }
        self.next_probe =
            Some(now + Duration::from_millis(if target.is_some() { 100 } else { 300 }));
        if self.session.as_ref().map(|s| s.target) != target {
            if let (Some(session), Some(target)) = (&mut self.session, target)
                && session.target.same_window(target)
            {
                session.reposition(target);
                return;
            }
            self.session = target
                .map(|target| Session::with_extra(target, prefs, self.options.extra, preview, now));
            if let Some(session) = &mut self.session
                && self.options.extra.enabled(prefs)
                && !preview
            {
                session
                    .performance
                    .connect(&mut self.sampler, session.target.pid);
            }
        }
    }

    pub(crate) fn voice_changed(&mut self) {
        if let Some(session) = &mut self.session
            && !session.preview
        {
            session.voice_dirty = true;
        }
    }

    pub(crate) fn clear_messages(&mut self) {
        if let Some(session) = &mut self.session
            && !session.preview
        {
            session.messages.clear();
            session.messages_dirty = true;
        }
    }

    pub(crate) fn clear_channel_messages(&mut self) {
        if let Some(session) = &mut self.session
            && !session.preview
        {
            let before = session.messages.len();
            session.messages.retain(|m| m.kind != Kind::Channel);
            if session.messages.len() != before {
                session.messages_dirty = true;
            }
        }
    }

    pub(crate) fn message(&mut self, kind: Kind, name: &str, text: &str) {
        if let Some(session) = &mut self.session
            && !session.preview
            && session.prefs.messages
        {
            session.push(kind, name, text, Instant::now());
        }
    }
}

const FADE_IN: Duration = Duration::from_millis(150);
const IDLE_HOLD: Duration = Duration::from_millis(320);
const FADE_OUT: Duration = Duration::from_millis(240);

#[derive(Default)]
struct VoiceFade {
    alpha: u8,
    transition: Option<Transition>,
}

struct Transition {
    start: Instant,
    from: u8,
    to: u8,
    duration: Duration,
}

impl VoiceFade {
    fn advance(&mut self, now: Instant) {
        let Some(t) = &self.transition else { return };
        let elapsed = now.saturating_duration_since(t.start);
        if elapsed >= t.duration {
            self.alpha = t.to;
            self.transition = None;
        } else {
            let f = elapsed.as_secs_f32() / t.duration.as_secs_f32();
            let eased = f * f * (3. - 2. * f);
            self.alpha =
                (f32::from(t.from) + (f32::from(t.to) - f32::from(t.from)) * eased).round() as u8;
        }
    }

    fn target(&mut self, visible: bool, now: Instant, animate: bool) {
        let to = if visible { 255 } else { 0 };
        if !animate {
            self.transition = None;
            self.alpha = to;
        } else if self.alpha == to {
            self.transition = None;
        } else if !self.transition.as_ref().is_some_and(|t| t.to == to) {
            self.transition = Some(Transition {
                start: if visible { now } else { now + IDLE_HOLD },
                from: self.alpha,
                to,
                duration: if visible { FADE_IN } else { FADE_OUT },
            });
        }
    }
}

struct Session {
    target: Target,
    prefs: OverlayPreferences,
    extra: Extra,
    preview: bool,
    display: Option<Display>,
    last_voice: Option<Voice>,
    fade: VoiceFade,
    voice_dirty: bool,
    messages: Vec<Message>,
    messages_dirty: bool,
    performance: performance::Panel,
}

impl Session {
    fn reposition(&mut self, target: Target) {
        self.target = target;
        if let Some(display) = &mut self.display
            && display.reposition(target)
        {
            return;
        }
        self.display = None;
        self.voice_dirty = true;
        self.last_voice = None;
        self.messages_dirty = !self.messages.is_empty();
        self.performance.dirty = self.extra.enabled(self.prefs);
    }

    #[cfg(test)]
    fn new(target: Target, prefs: OverlayPreferences, preview: bool, now: Instant) -> Self {
        Self::with_extra(target, prefs, Extra::default(), preview, now)
    }

    fn with_extra(
        target: Target,
        prefs: OverlayPreferences,
        extra: Extra,
        preview: bool,
        now: Instant,
    ) -> Self {
        let mut session = Self {
            target,
            extra,
            prefs,
            preview,
            display: None,
            last_voice: None,
            fade: VoiceFade::default(),
            voice_dirty: true,
            messages: Vec::new(),
            messages_dirty: false,
            performance: performance::Panel::with_extra(prefs, extra, preview),
        };
        if preview && prefs.messages {
            session.push(
                Kind::Channel,
                crate::i18n::tr("云雀"),
                crate::i18n::tr("准备好了吗？在大厅等你。"),
                now,
            );
        }
        session
    }

    fn push(&mut self, kind: Kind, name: &str, text: &str, now: Instant) {
        if self.messages.len() == MAX_MESSAGES {
            self.messages.remove(0);
        }
        self.messages.push(Message {
            kind,
            name: line(name),
            text: self
                .prefs
                .show_text
                .then(|| line(text))
                .filter(|s| !s.is_empty()),
            expires: now + MESSAGE_LIFETIME,
        });
        self.messages_dirty = true;
    }

    fn expire(&mut self, now: Instant) {
        if self.messages.first().is_some_and(|m| m.expires <= now) {
            self.messages.retain(|m| m.expires > now);
            self.messages_dirty = true;
        }
    }

    fn present(&mut self, voice: Option<Voice>) -> anyhow::Result<()> {
        self.present_at(voice, Instant::now())
    }

    fn present_at(&mut self, voice: Option<Voice>, now: Instant) -> anyhow::Result<()> {
        if !self.messages.is_empty() {
            self.expire(now);
        }
        let old_alpha = self.fade.alpha;
        self.fade.advance(now);
        let repaint = self.voice_dirty && voice.is_some() && self.last_voice != voice;
        if self.voice_dirty {
            self.voice_dirty = false;
            self.fade
                .target(voice.is_some(), now, self.prefs.auto_hide_voice);
            if repaint {
                self.last_voice = voice;
            }
        }
        let update_voice = repaint || old_alpha != self.fade.alpha;
        let scroll = self.performance.scroll(now);
        if !update_voice && !self.messages_dirty && !self.performance.dirty && !scroll {
            return Ok(());
        }
        if self.display.is_none()
            && (self.last_voice.is_some() || !self.messages.is_empty() || self.performance.dirty)
        {
            self.display = Some(Display::new(self.target, self.prefs, self.extra)?);
        }
        if let Some(display) = &mut self.display {
            display.set_transparency(self.prefs.background_transparency);
            if update_voice && let Some(content) = self.last_voice.as_ref() {
                display.voice(content, self.fade.alpha, repaint)?;
                if self.fade.alpha == 0 && self.fade.transition.is_none() {
                    self.last_voice = None;
                }
            }
            if self.messages_dirty {
                display.messages(&self.messages)?;
            }
            if self.performance.dirty {
                display.performance(&self.performance.sample, self.performance.offset())?;
                self.performance.dirty = false;
            } else if scroll {
                display.scroll(self.performance.offset(), self.performance.sample.preview)?;
            }
        }
        if self.messages.is_empty() && !self.prefs.voice && !self.extra.enabled(self.prefs) {
            self.display = None;
        }
        self.messages_dirty = false;
        Ok(())
    }
}
