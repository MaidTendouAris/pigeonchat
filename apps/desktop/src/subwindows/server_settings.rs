use crate::appearance::rgb;
use crate::i18n::tr;
mod access;
use super::{SubWindow, sub_input, win_action};
use crate::{
    files::size as fmt_bytes,
    settings::SettingsPage,
    view::{
        BLUE, BLUE_BG, CLOUD, DIM, GREEN, GREEN_BG, INK, LINE, Look, MUTED, PAPER, RED, RED_BG,
        WASH, badge, card, column, field_view, icon, role_name, row, secondary, section_title,
    },
    workspace::{FollowUp, Workspace, set},
};
use gpui_kit::{
    assets::IconName,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Input, InputEvent, InputState},
        switch::Switch,
    },
    *,
};
use pigeon_protocol::{
    ChatPolicy, Command, Role,
    files::{Deny, FileRequest, Policy, Right, Route, mib, valid_digest},
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct NumericInputs {
    session_limit: Option<(u32, Entity<InputState>)>,
    profile: Option<[Entity<InputState>; 3]>,
    confirm_invite: bool,
    revoke: Option<String>,
    invite_fields: Option<(Entity<InputState>, Entity<InputState>)>,
    code_offset: usize,
    invite_notice: Option<String>,
    pub(super) chat_fields: HashMap<&'static str, Entity<InputState>>,
    pub(super) file_fields: HashMap<&'static str, Entity<InputState>>,
    pub(super) chat_errors: HashMap<&'static str, String>,
    pub(super) file_errors: HashMap<&'static str, String>,
    pub(super) synced_chat_rev: Option<u64>,
    pub(super) synced_file_rev: Option<u64>,
    pub(super) synced_chat_has_draft: bool,
    pub(super) synced_file_has_draft: bool,
    pub(super) syncing: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ServerSection {
    #[default]
    Overview,
    Messaging,
    Files,
    Access,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FileTab {
    Channels,
    #[default]
    General,
    Bandwidth,
    Storage,
    Permissions,
    Monitor,
    R2,
}

#[derive(Clone, Copy)]
struct LimitSpec {
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    min: u32,
    max: u32,
    hint: &'static str,
}

#[derive(Clone, Copy)]
struct ChatLimitSpec {
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    min: u16,
    max: u16,
}

const CHAT_LIMIT_SPECS: &[ChatLimitSpec] = &[
    ChatLimitSpec {
        key: "days",
        label: "保留天数",
        unit: "天",
        min: 1,
        max: 90,
    },
    ChatLimitSpec {
        key: "per_channel",
        label: "每频道消息上限",
        unit: "条",
        min: 1,
        max: 2000,
    },
    ChatLimitSpec {
        key: "characters",
        label: "单条字数上限",
        unit: "字",
        min: 1,
        max: 2000,
    },
    ChatLimitSpec {
        key: "burst",
        label: "每人每 10 秒条数",
        unit: "条",
        min: 1,
        max: 30,
    },
    ChatLimitSpec {
        key: "out_kbps",
        label: "消息出口限速",
        unit: "kbps",
        min: 32,
        max: 8192,
    },
];

const ROOM_IMAGE_SPEC: LimitSpec = LimitSpec {
    key: "room.image_mib",
    label: "单文件上限",
    unit: "MiB",
    min: 1,
    max: 4096,
    hint: "范围 1–4096 MiB",
};

const ROOM_VIDEO_SPEC: LimitSpec = LimitSpec {
    key: "room.video_mib",
    label: "单文件上限",
    unit: "MiB",
    min: 1,
    max: 4096,
    hint: "范围 1–4096 MiB",
};

const ROOM_FILE_SPEC: LimitSpec = LimitSpec {
    key: "room.file_mib",
    label: "单文件上限",
    unit: "MiB",
    min: 1,
    max: 4096,
    hint: "须不小于已启用的图片与视频上限",
};

const GLOBAL_BW_SPECS: &[LimitSpec] = &[
    LimitSpec {
        key: "uplink_kbps",
        label: "公网总出口带宽",
        unit: "kbps",
        min: 1,
        max: 1_000_000,
        hint: "服务器实际公网出口，用于语音预留计算",
    },
    LimitSpec {
        key: "reserve_percent",
        label: "语音带宽预留",
        unit: "%",
        min: 0,
        max: 99,
        hint: "始终优先留给语音通话的出口比例",
    },
    LimitSpec {
        key: "out_kbps",
        label: "全服文件出口上限",
        unit: "kbps",
        min: 1,
        max: 1_000_000,
        hint: "1 Mbps = 1000 kbps",
    },
    LimitSpec {
        key: "in_kbps",
        label: "全服文件入口上限",
        unit: "kbps",
        min: 1,
        max: 1_000_000,
        hint: "服务器接收上传与中转的总速率上限",
    },
    LimitSpec {
        key: "day_mib",
        label: "每日出口总配额",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "超出后当日自动限流服务器文件出口",
    },
];

const USER_BW_SPECS: &[LimitSpec] = &[
    LimitSpec {
        key: "user_up_kbps",
        label: "个人上传限速",
        unit: "kbps",
        min: 1,
        max: 1_000_000,
        hint: "单个成员上传至服务器或中转的速率上限",
    },
    LimitSpec {
        key: "user_down_kbps",
        label: "个人下载限速",
        unit: "kbps",
        min: 1,
        max: 1_000_000,
        hint: "单个成员从服务器下载的速率上限",
    },
    LimitSpec {
        key: "direct_kbps",
        label: "单任务直连限速",
        unit: "kbps",
        min: 1,
        max: 1_000_000,
        hint: "单条点对点直连任务的速率上限",
    },
    LimitSpec {
        key: "direct_total_kbps",
        label: "个人直连总限速",
        unit: "kbps",
        min: 1,
        max: 1_000_000,
        hint: "单个成员全部直连任务合计速率上限",
    },
];

const CONCURRENCY_SPECS: &[LimitSpec] = &[
    LimitSpec {
        key: "direct_up",
        label: "直连上传并发",
        unit: "个",
        min: 1,
        max: 8,
        hint: "每人同时直连发送的任务数",
    },
    LimitSpec {
        key: "direct_down",
        label: "直连下载并发",
        unit: "个",
        min: 1,
        max: 8,
        hint: "每人同时直连接收的任务数",
    },
    LimitSpec {
        key: "relays",
        label: "全服中转并发",
        unit: "个",
        min: 1,
        max: 8,
        hint: "服务器同时流式中转的任务数",
    },
    LimitSpec {
        key: "uploads",
        label: "全服留存上传并发",
        unit: "个",
        min: 1,
        max: 8,
        hint: "服务器同时写入磁盘的上传任务数",
    },
    LimitSpec {
        key: "downloads_max",
        label: "全服留存下载并发",
        unit: "个",
        min: 1,
        max: 8,
        hint: "服务器同时读取发送的下载任务数",
    },
    LimitSpec {
        key: "queue",
        label: "等待队列长度",
        unit: "项",
        min: 1,
        max: 128,
        hint: "超出并发上限时可排队的任务数量",
    },
    LimitSpec {
        key: "lease_secs",
        label: "直连授权时长",
        unit: "秒",
        min: 6,
        max: 60,
        hint: "单次直连租约的有效秒数",
    },
    LimitSpec {
        key: "recovery_secs",
        label: "高负载恢复等待",
        unit: "秒",
        min: 1,
        max: 120,
        hint: "语音降噪限流后恢复文件速率的缓冲秒数",
    },
];

const SIZE_SPECS: &[LimitSpec] = &[
    LimitSpec {
        key: "small_mib",
        label: "大文件分界",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "超过此大小视为大文件；留存上限不得高于此值",
    },
    LimitSpec {
        key: "store_mib",
        label: "服务器留存上限",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "单文件允许上传留存到服务器的最大体积",
    },
    LimitSpec {
        key: "image_mib",
        label: "图片大小上限",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "单张图片允许的最大体积",
    },
    LimitSpec {
        key: "video_mib",
        label: "视频大小上限",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "单个视频允许的最大体积",
    },
    LimitSpec {
        key: "relay_mib",
        label: "在线中转上限",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "单文件经服务器中转的最大体积",
    },
    LimitSpec {
        key: "direct_mib",
        label: "点对点直连上限",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "单文件点对点直连的最大体积",
    },
];

const QUOTA_SPECS: &[LimitSpec] = &[
    LimitSpec {
        key: "total_mib",
        label: "全服存储总容量",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "服务器磁盘上可留存文件的总上限",
    },
    LimitSpec {
        key: "user_mib",
        label: "单用户容量配额",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "单个成员在服务器上可占用的总空间",
    },
    LimitSpec {
        key: "channel_mib",
        label: "单频道容量配额",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "单个文字频道可留存文件的总空间",
    },
    LimitSpec {
        key: "count",
        label: "全服文件数上限",
        unit: "个",
        min: 1,
        max: 10_000,
        hint: "服务器留存文件总条数上限",
    },
    LimitSpec {
        key: "user_count",
        label: "单用户文件数上限",
        unit: "个",
        min: 1,
        max: 10_000,
        hint: "单个成员可留存的文件条数上限",
    },
];

const RETENTION_SPECS: &[LimitSpec] = &[
    LimitSpec {
        key: "hours",
        label: "最长留存时长",
        unit: "小时",
        min: 1,
        max: 168,
        hint: "留存文件到期后自动清理",
    },
    LimitSpec {
        key: "partial_hours",
        label: "未完成传输保留",
        unit: "小时",
        min: 1,
        max: 24,
        hint: "中断上传的临时分片最长保留时间",
    },
    LimitSpec {
        key: "free_mib",
        label: "磁盘最小预留空间",
        unit: "MiB",
        min: 1,
        max: 16_777_216,
        hint: "剩余磁盘低于此值时拒绝新留存",
    },
    LimitSpec {
        key: "high",
        label: "自动清理触发水位",
        unit: "%",
        min: 2,
        max: 100,
        hint: "容量占比达到此值时触发自动回收",
    },
    LimitSpec {
        key: "low",
        label: "自动清理目标水位",
        unit: "%",
        min: 1,
        max: 99,
        hint: "回收旧文件直至占比低于此值（须小于触发水位）",
    },
];

fn all_file_limit_specs() -> impl Iterator<Item = LimitSpec> {
    [ROOM_IMAGE_SPEC, ROOM_VIDEO_SPEC, ROOM_FILE_SPEC]
        .into_iter()
        .chain(GLOBAL_BW_SPECS.iter().copied())
        .chain(USER_BW_SPECS.iter().copied())
        .chain(CONCURRENCY_SPECS.iter().copied())
        .chain(SIZE_SPECS.iter().copied())
        .chain(QUOTA_SPECS.iter().copied())
        .chain(RETENTION_SPECS.iter().copied())
}

fn read_chat_u16(p: ChatPolicy, key: &str) -> u16 {
    match key {
        "days" => p.days,
        "per_channel" => p.per_channel,
        "characters" => p.characters,
        "burst" => p.burst,
        "out_kbps" => p.out_kbps,
        _ => 0,
    }
}

fn write_chat_u16(p: &mut ChatPolicy, key: &str, value: u16) {
    match key {
        "days" => p.days = value,
        "per_channel" => p.per_channel = value,
        "characters" => p.characters = value,
        "burst" => p.burst = value,
        "out_kbps" => p.out_kbps = value,
        _ => {}
    }
}

fn display_unit(unit: &'static str) -> &'static str {
    match unit {
        "MiB" | "kbps" | "%" | "" => unit,
        other => crate::i18n::tr(other),
    }
}

fn conversion_hint(val: u32, unit: &str) -> Option<String> {
    if unit == "kbps" && val >= 1000 {
        Some(format!("{:.1} Mbps", val as f64 / 1000.0))
    } else if unit == "MiB" && val >= 1024 {
        Some(format!("{:.1} GiB", val as f64 / 1024.0))
    } else {
        None
    }
}

const RIGHTS: &[(Right, &str)] = &[
    (Right::Send, "发送"),
    (Right::Receive, "接收"),
    (Right::Share, "分享"),
    (Right::Store, "留存"),
    (Right::Relay, "中转"),
    (Right::Large, "大文件"),
    (Right::Remove, "撤回"),
    (Right::Manage, "管理"),
];

fn privacy_hint(mode: u8) -> &'static str {
    match mode {
        1 => crate::i18n::tr("仅与收藏联系人建立直连，其余成员无法与你直连。"),
        2 => crate::i18n::tr("禁用点对点直连，避免暴露本机 IP；仍可用中转或留存。"),
        3 => crate::i18n::tr("拒收私聊文件附件，频道内文件按常规确认。"),
        _ => crate::i18n::tr("每次直连前由你确认；直连会让对方看到连接 IP。"),
    }
}

fn mutate_policy_draft(ws: &mut Workspace, f: impl FnOnce(&mut Policy)) {
    if ws.files.edit.is_none() {
        ws.files.edit = ws.files.policy.clone();
    }
    if let Some(p) = &mut ws.files.edit {
        f(p);
    }
}

pub(super) fn set_policy_key(ws: &mut Workspace, key: &str, value: serde_json::Value) {
    mutate_policy_draft(ws, |p| {
        if let Some(key) = key.strip_prefix("room.") {
            let mut rules = p.channel_media.unwrap_or_default();
            match key {
                "images" => rules.images = value.as_bool().unwrap_or(false),
                "videos" => rules.videos = value.as_bool().unwrap_or(false),
                "files" => rules.files = value.as_bool().unwrap_or(false),
                "image_mib" => rules.image_mib = value.as_u64().unwrap_or_default() as u32,
                "video_mib" => rules.video_mib = value.as_u64().unwrap_or_default() as u32,
                "file_mib" => rules.file_mib = value.as_u64().unwrap_or_default() as u32,
                _ => return,
            }
            if rules.any() && !p.enabled {
                p.enabled = true;
                p.private = false;
            }
            p.channel = rules.any();
            p.channel_media = Some(rules);
            return;
        }
        let mut data = serde_json::to_value(&*p).expect("policy");
        data[key] = value;
        if let Ok(updated) = serde_json::from_value(data) {
            *p = updated;
        }
    });
}

fn read_policy_u32(p: &Policy, key: &str) -> u32 {
    if let Some(key) = key.strip_prefix("room.") {
        let rules = p.channel_media.unwrap_or_default();
        return match key {
            "image_mib" => rules.image_mib,
            "video_mib" => rules.video_mib,
            "file_mib" => rules.file_mib,
            _ => 0,
        };
    }
    serde_json::to_value(p)
        .ok()
        .and_then(|v| v[key].as_u64())
        .unwrap_or(0) as u32
}

impl SubWindow {
    pub(super) fn sync_server_numeric_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = self
            .workspace
            .read(cx)
            .snapshot
            .as_ref()
            .map(|s| s.max_sessions);
        if live != self.numeric.session_limit.as_ref().map(|(limit, _)| *limit) {
            self.numeric.session_limit = live.map(|limit| {
                (
                    limit,
                    sub_input(window, cx, "1–2147483647", &limit.to_string(), false),
                )
            });
        }
        if self.numeric.profile.is_none()
            && let Some(state) = self.workspace.read(cx).snapshot.clone()
        {
            self.numeric.profile = Some([
                sub_input(window, cx, tr("服务器名称"), &state.server, false),
                sub_input(window, cx, "🎮", &state.profile.icon, false),
                sub_input(window, cx, tr("欢迎语"), &state.profile.welcome, false),
            ]);
        }
        if self.numeric.invite_fields.is_none() {
            self.numeric.invite_fields = Some((
                sub_input(window, cx, "1–500", "1", false),
                sub_input(window, cx, "1–525600", "1440", false),
            ));
        }
        let (live_chat, edit_chat, live_file, edit_file) = {
            let ws = self.workspace.read(cx);
            (
                ws.snapshot.as_ref().map(|s| s.chat),
                ws.chat_edit,
                ws.files.policy.clone(),
                ws.files.edit.clone(),
            )
        };

        // 1. Lazily create & subscribe chat limit inputs.
        if self.numeric.chat_fields.is_empty() {
            let effective = edit_chat.or(live_chat).unwrap_or_default();
            let days = self
                .workspace
                .read(cx)
                .snapshot
                .as_ref()
                .map_or(90, |s| s.history_days.clamp(1, 90));
            for &mut_spec in CHAT_LIMIT_SPECS {
                let mut spec = mut_spec;
                if spec.key == "days" {
                    spec.max = days;
                }
                let placeholder = format!("{}–{}", spec.min, spec.max);
                let initial = read_chat_u16(effective, spec.key).to_string();
                let input = sub_input(window, cx, &placeholder, &initial, false);
                cx.subscribe(&input, move |this, input, event, cx| {
                    if !matches!(event, InputEvent::Change) || this.numeric.syncing {
                        return;
                    }
                    let raw = input.read(cx).value().trim().to_owned();
                    let live = {
                        let ws = this.workspace.read(cx);
                        let Some(state) = ws.snapshot.as_ref() else {
                            return;
                        };
                        if ws.chat_edit.is_none()
                            && raw == read_chat_u16(state.chat, spec.key).to_string()
                        {
                            return;
                        }
                        state.chat
                    };
                    match raw.parse::<u16>() {
                        Ok(n) if (spec.min..=spec.max).contains(&n) => {
                            this.numeric.chat_errors.remove(spec.key);
                            this.update_ws(cx, |ws, _| {
                                let p = ws.chat_edit.get_or_insert(live);
                                write_chat_u16(p, spec.key, n);
                                ws.confirm = None;
                            });
                        }
                        Ok(n) => {
                            this.numeric.chat_errors.insert(
                                spec.key,
                                localized!(
                                    "数值须为 {}–{} {}",
                                    "Must be {}–{} {}",
                                    spec.min,
                                    spec.max,
                                    display_unit(spec.unit)
                                ),
                            );
                            this.update_ws(cx, |ws, _| {
                                let p = ws.chat_edit.get_or_insert(live);
                                write_chat_u16(p, spec.key, n);
                                ws.confirm = None;
                            });
                        }
                        Err(_) => {
                            this.numeric.chat_errors.insert(
                                spec.key,
                                localized!(
                                    "请输入 {}–{} 的整数",
                                    "Enter an integer between {} and {}",
                                    spec.min,
                                    spec.max
                                ),
                            );
                            this.update_ws(cx, |ws, _| {
                                ws.chat_edit.get_or_insert(live);
                                ws.confirm = None;
                            });
                        }
                    }
                    cx.notify();
                })
                .detach();
                self.numeric.chat_fields.insert(spec.key, input);
            }
            self.numeric.synced_chat_rev = live_chat.map(|c| c.revision);
            self.numeric.synced_chat_has_draft = edit_chat.is_some();
        } else if edit_chat.is_none()
            && (self.numeric.synced_chat_rev != live_chat.map(|c| c.revision)
                || self.numeric.synced_chat_has_draft)
        {
            if let Some(chat) = live_chat {
                self.sync_chat_inputs_to(chat, window, cx);
            }
            self.numeric.synced_chat_rev = live_chat.map(|c| c.revision);
        }
        self.numeric.synced_chat_has_draft = edit_chat.is_some();

        // 2. Lazily create & subscribe file limit inputs.
        if self.numeric.file_fields.is_empty() {
            let effective = edit_file
                .as_ref()
                .or(live_file.as_ref())
                .cloned()
                .unwrap_or_default();
            for spec in all_file_limit_specs() {
                let placeholder = format!("{}–{}", spec.min, spec.max);
                let initial = read_policy_u32(&effective, spec.key).to_string();
                let input = sub_input(window, cx, &placeholder, &initial, false);
                cx.subscribe(&input, move |this, input, event, cx| {
                    if !matches!(event, InputEvent::Change) || this.numeric.syncing {
                        return;
                    }
                    let raw = input.read(cx).value().trim().to_owned();
                    let unchanged_live = {
                        let ws = this.workspace.read(cx);
                        let Some(live) = ws.files.policy.as_ref() else {
                            return;
                        };
                        ws.files.edit.is_none()
                            && raw == read_policy_u32(live, spec.key).to_string()
                    };
                    if unchanged_live {
                        return;
                    }
                    match raw.parse::<u32>() {
                        Ok(n) if (spec.min..=spec.max).contains(&n) => {
                            this.numeric.file_errors.remove(spec.key);
                            this.update_ws(cx, |ws, _| {
                                set_policy_key(ws, spec.key, n.into());
                            });
                        }
                        Ok(n) => {
                            this.numeric.file_errors.insert(
                                spec.key,
                                localized!(
                                    "数值须为 {}–{} {}",
                                    "Must be {}–{} {}",
                                    spec.min,
                                    spec.max,
                                    display_unit(spec.unit)
                                ),
                            );
                            this.update_ws(cx, |ws, _| {
                                set_policy_key(ws, spec.key, n.into());
                            });
                        }
                        Err(_) => {
                            this.numeric.file_errors.insert(
                                spec.key,
                                localized!(
                                    "请输入 {}–{} 的整数",
                                    "Enter an integer between {} and {}",
                                    spec.min,
                                    spec.max
                                ),
                            );
                            this.update_ws(cx, |ws, _| {
                                mutate_policy_draft(ws, |_| {});
                            });
                        }
                    }
                    cx.notify();
                })
                .detach();
                self.numeric.file_fields.insert(spec.key, input);
            }
            self.numeric.synced_file_rev = live_file.as_ref().map(|p| p.revision);
            self.numeric.synced_file_has_draft = edit_file.is_some();
        } else if edit_file.is_none()
            && (self.numeric.synced_file_rev != live_file.as_ref().map(|p| p.revision)
                || self.numeric.synced_file_has_draft)
        {
            if let Some(policy) = live_file.as_ref() {
                self.sync_file_inputs_to(policy, window, cx);
            }
            self.numeric.synced_file_rev = live_file.as_ref().map(|p| p.revision);
        }
        self.numeric.synced_file_has_draft = edit_file.is_some();
    }

    fn sync_chat_inputs_to(
        &mut self,
        policy: ChatPolicy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.numeric.chat_errors.clear();
        self.numeric.syncing = true;
        for &spec in CHAT_LIMIT_SPECS {
            if let Some(input) = self.numeric.chat_fields.get(spec.key).cloned() {
                let target = read_chat_u16(policy, spec.key).to_string();
                if input.read(cx).value().as_str() != target {
                    set(&input, &target, window, cx);
                }
            }
        }
        self.numeric.syncing = false;
    }

    fn sync_file_inputs_to(
        &mut self,
        policy: &Policy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.numeric.file_errors.clear();
        self.numeric.syncing = true;
        for spec in all_file_limit_specs() {
            if let Some(input) = self.numeric.file_fields.get(spec.key).cloned() {
                let target = read_policy_u32(policy, spec.key).to_string();
                if input.read(cx).value().as_str() != target {
                    set(&input, &target, window, cx);
                }
            }
        }
        self.numeric.syncing = false;
    }

    fn reset_room_media_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = Policy::default();
        self.numeric.syncing = true;
        for key in ["room.image_mib", "room.video_mib", "room.file_mib"] {
            self.numeric.file_errors.remove(key);
            if let Some(input) = self.numeric.file_fields.get(key).cloned() {
                let target = read_policy_u32(&defaults, key).to_string();
                if input.read(cx).value().as_str() != target {
                    set(&input, &target, window, cx);
                }
            }
        }
        self.numeric.syncing = false;
    }

    fn file_limit_error(&self, policy: &Policy, key: &'static str) -> Option<String> {
        if let Some(err) = self.numeric.file_errors.get(key) {
            return Some(err.clone());
        }
        match key {
            "room.file_mib" => {
                let r = policy.channel_media.unwrap_or_default();
                if r.files {
                    let img_bad = r.images
                        && !self.numeric.file_errors.contains_key("room.image_mib")
                        && r.file_mib < r.image_mib;
                    let vid_bad = r.videos
                        && !self.numeric.file_errors.contains_key("room.video_mib")
                        && r.file_mib < r.video_mib;
                    if vid_bad && (!img_bad || r.video_mib >= r.image_mib) {
                        return Some(localized!(
                            "通用文件上限须 ≥ {} MiB（不得小于视频上限）",
                            "Must be ≥ {} MiB (cannot be below video limit)",
                            r.video_mib
                        ));
                    }
                    if img_bad {
                        return Some(localized!(
                            "通用文件上限须 ≥ {} MiB（不得小于图片上限）",
                            "Must be ≥ {} MiB (cannot be below image limit)",
                            r.image_mib
                        ));
                    }
                }
                None
            }
            "room.video_mib" => {
                let r = policy.channel_media.unwrap_or_default();
                if r.files
                    && r.videos
                    && !self.numeric.file_errors.contains_key("room.file_mib")
                    && r.file_mib < r.video_mib
                {
                    return Some(localized!(
                        "大于当前通用文件上限（{} MiB），请同步将通用文件上限设为 ≥ {} MiB",
                        "Exceeds general file limit ({} MiB); raise general file limit to ≥ {} MiB",
                        r.file_mib,
                        r.video_mib
                    ));
                }
                None
            }
            "room.image_mib" => {
                let r = policy.channel_media.unwrap_or_default();
                if r.files
                    && r.images
                    && !self.numeric.file_errors.contains_key("room.file_mib")
                    && r.file_mib < r.image_mib
                {
                    return Some(localized!(
                        "大于当前通用文件上限（{} MiB），请同步将通用文件上限设为 ≥ {} MiB",
                        "Exceeds general file limit ({} MiB); raise general file limit to ≥ {} MiB",
                        r.file_mib,
                        r.image_mib
                    ));
                }
                None
            }
            "store_mib" => {
                if !self.numeric.file_errors.contains_key("small_mib")
                    && policy.store_mib > policy.small_mib
                {
                    return Some(localized!(
                        "留存上限不得超过大文件分界（{} MiB）",
                        "Storage limit cannot exceed large-file threshold ({} MiB)",
                        policy.small_mib
                    ));
                }
                None
            }
            "small_mib" => {
                if !self.numeric.file_errors.contains_key("store_mib")
                    && policy.store_mib > policy.small_mib
                {
                    return Some(localized!(
                        "大文件分界不得低于留存上限（{} MiB）",
                        "Large-file threshold cannot be below storage limit ({} MiB)",
                        policy.store_mib
                    ));
                }
                None
            }
            "low" => {
                if !self.numeric.file_errors.contains_key("high") && policy.low >= policy.high {
                    return Some(localized!(
                        "目标水位须小于触发水位（{} %）",
                        "Target level must be below trigger level ({} %)",
                        policy.high
                    ));
                }
                None
            }
            "high" => {
                if !self.numeric.file_errors.contains_key("low") && policy.low >= policy.high {
                    return Some(localized!(
                        "触发水位须大于目标水位（{} %）",
                        "Trigger level must be above target level ({} %)",
                        policy.low
                    ));
                }
                None
            }
            _ => None,
        }
    }

    fn active_file_input_error(&self, draft: &Policy) -> Option<String> {
        for spec in all_file_limit_specs() {
            if let Some(room_key) = spec.key.strip_prefix("room.") {
                let Some(rules) = draft.channel_media else {
                    continue;
                };
                let enabled = match room_key {
                    "image_mib" => rules.images,
                    "video_mib" => rules.videos,
                    "file_mib" => rules.files,
                    _ => false,
                };
                if !enabled {
                    continue;
                }
            }
            if let Some(err) = self.numeric.file_errors.get(spec.key) {
                let name = match spec.key {
                    "room.image_mib" => crate::i18n::tr("图片"),
                    "room.video_mib" => crate::i18n::tr("视频"),
                    "room.file_mib" => crate::i18n::tr("通用文件"),
                    _ => crate::i18n::tr(spec.label),
                };
                return Some(format!("{name}：{err}"));
            }
        }
        None
    }

    pub(super) fn render_server_settings(&self, cx: &Context<Self>) -> Div {
        let ws = self.workspace.read(cx);
        let (Some(state), Some(me)) = (ws.snapshot.as_ref(), ws.me()) else {
            return column()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .p_6()
                .child(
                    card()
                        .max_w(px(460.))
                        .items_center()
                        .gap_3()
                        .py_6()
                        .child(
                            row()
                                .size(px(48.))
                                .justify_center()
                                .rounded_lg()
                                .bg(rgb(BLUE_BG))
                                .child(icon(IconName::Network, BLUE, 22.)),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .text_size(px(16.))
                                .child(crate::i18n::tr("当前未连接服务器")),
                        )
                        .child(
                            secondary(crate::i18n::tr(
                                "连接到服务器后，可在此查看服务器信息、领取服主权限、设置服务器密码及管理消息与文件传输策略。",
                            ))
                            .text_center(),
                        )
                        .child(win_action(
                            "server-win-close-offline",
                            crate::i18n::tr("关闭窗口"),
                            Look::Outline,
                            cx,
                            |_, w, _| w.remove_window(),
                        )),
                );
        };

        let owner = me.role == Role::Owner;
        let role_colors = match me.role {
            Role::Owner => (GREEN, GREEN_BG),
            Role::Admin => (BLUE, BLUE_BG),
            _ => (MUTED, CLOUD),
        };
        let files_on = ws.files.policy.as_ref().is_some_and(|p| p.enabled);
        let files_dirty = ws.files.edit.is_some();
        let chat_dirty = ws.chat_edit.is_some();

        let nav_items = [
            (
                ServerSection::Overview,
                crate::i18n::tr("概览与访问"),
                IconName::Network,
                None,
            ),
            (
                ServerSection::Messaging,
                crate::i18n::tr("消息与频道"),
                IconName::MessagesSquare,
                chat_dirty.then_some(BLUE),
            ),
            (
                ServerSection::Files,
                crate::i18n::tr("文件传输"),
                IconName::Paperclip,
                if files_dirty {
                    Some(BLUE)
                } else if files_on {
                    Some(GREEN)
                } else {
                    None
                },
            ),
            (
                ServerSection::Access,
                crate::i18n::tr("传输与邀请"),
                IconName::KeyRound,
                None,
            ),
        ];

        let sidebar = column()
            .w(px(204.))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(CLOUD))
            .border_r_1()
            .border_color(rgb(LINE))
            .p_3()
            .gap_3()
            .child(
                column()
                    .gap_1p5()
                    .p_2p5()
                    .rounded_lg()
                    .bg(rgb(PAPER))
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(
                        row()
                            .gap_2()
                            .child(icon(IconName::Network, BLUE, 16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::BOLD)
                                    .text_size(px(14.))
                                    .child(state.server.clone()),
                            ),
                    )
                    .child(
                        row()
                            .gap_1p5()
                            .flex_wrap()
                            .child(badge(role_name(me.role), role_colors.0, role_colors.1))
                            .child(secondary(localized!(
                                "{} 人在线",
                                "{} online",
                                state.members.len()
                            ))),
                    ),
            )
            .child(
                column()
                    .flex_1()
                    .gap_1()
                    .children(nav_items.into_iter().enumerate().map(
                        |(idx, (section, label, sym, indicator))| {
                            let active = self.server_section == section;
                            Button::new(("srv-nav", idx))
                                .accessibility_label(label)
                                .custom(ButtonCustomVariant::new(cx))
                                .p_0()
                                .w_full()
                                .h(px(36.))
                                .child(
                                    row()
                                        .w_full()
                                        .h_full()
                                        .px_2p5()
                                        .rounded_md()
                                        .bg(rgb(if active { BLUE_BG } else { CLOUD }))
                                        .hover(move |s| {
                                            s.bg(rgb(if active { BLUE_BG } else { 0xe5eef9 }))
                                        })
                                        .gap_2()
                                        .child(icon(sym, if active { BLUE } else { DIM }, 15.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(13.))
                                                .font_weight(if active {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .text_color(rgb(if active { BLUE } else { INK }))
                                                .child(label),
                                        )
                                        .children(indicator.map(|c| {
                                            div()
                                                .size(px(7.))
                                                .rounded_full()
                                                .bg(rgb(c))
                                                .flex_shrink_0()
                                        })),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.server_section = section;
                                    this.numeric.invite_notice = None;
                                    this.numeric.confirm_invite = false;
                                    this.numeric.revoke = None;
                                    this.update_ws(cx, |ws, _| {
                                        ws.notice = None;
                                        if section == ServerSection::Access && ws.admin() {
                                            ws.request(
                                                Command::ListInvites { before: None },
                                                Some(FollowUp::Quiet),
                                            );
                                        }
                                    });
                                    if section == ServerSection::Files {
                                        this.update_ws(cx, |ws, _| {
                                            if ws.files.policy.is_some() {
                                                ws.file_request(FileRequest::Inspect);
                                            }
                                        });
                                    }
                                    cx.notify();
                                }))
                        },
                    )),
            )
            .child(
                secondary(ws.profile.address.clone())
                    .font_family("Consolas")
                    .truncate()
                    .px_1(),
            );

        let content = match self.server_section {
            ServerSection::Overview => self.render_server_overview(ws, owner, cx),
            ServerSection::Access => self.render_server_access(ws, owner, cx),
            ServerSection::Messaging => self.render_server_messaging(ws, owner, cx),
            ServerSection::Files => self.render_server_files(ws, owner, cx),
        };

        let show_file_draft_bar =
            self.server_section == ServerSection::Files && owner && ws.files.edit.is_some();

        let main = column()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                self.scrolling
                    .bind(
                        column()
                            .id(("server-settings-scroll", self.server_section as usize))
                            .flex_1()
                            .min_h_0(),
                        ("server-settings-scroll", self.server_section as usize),
                        ws,
                        cx.entity_id(),
                    )
                    .p_5()
                    .gap_4()
                    .child(crate::motion::fade_in(
                        content,
                        ("section-enter", self.server_section as usize),
                    )),
            )
            .children(show_file_draft_bar.then(|| {
                crate::motion::enter(
                    self.render_file_draft_bar(ws, cx),
                    "file-draft-in",
                    crate::motion::EntranceStyle::Rise,
                )
            }));

        row()
            .items_stretch()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(sidebar)
            .child(main)
    }

    fn render_server_overview(&self, ws: &Workspace, owner: bool, cx: &Context<Self>) -> Div {
        let Some(state) = ws.snapshot.as_ref() else {
            return column();
        };
        let Some(me) = ws.me() else {
            return column();
        };
        let existing_bookmark = ws
            .profile
            .bookmarks
            .iter()
            .find(|entry| entry.address == ws.profile.address)
            .cloned();
        let channels_count = state
            .channels
            .iter()
            .filter(|v| !v.channel.category)
            .count();

        let mut overview = card()
            .gap_3()
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(section_title(IconName::Info, crate::i18n::tr("服务器概览")))
                    .child(
                        win_action(
                            "server-bots",
                            crate::i18n::tr("机器人"),
                            Look::Outline,
                            cx,
                            |this, _, cx| {
                                let ws = this.workspace.clone();
                                let _ = this.main_window.update(cx, |_, window, cx| {
                                    ws.update(cx, |ws, cx| {
                                        ws.open_settings(SettingsPage::Bots);
                                        cx.notify();
                                    });
                                    window.activate_window();
                                });
                            },
                        )
                        .small(),
                    )
                    .child(match existing_bookmark {
                        Some(bookmark) => win_action(
                            "server-edit-bookmark",
                            crate::i18n::tr("编辑书签"),
                            Look::Outline,
                            cx,
                            move |this, _, cx| {
                                let bookmark = bookmark.clone();
                                let main = this.main_window;
                                let ws = this.workspace.clone();
                                let _ = main.update(cx, |_, window, cx| {
                                    ws.update(cx, |ws, cx| {
                                        ws.open_settings(SettingsPage::Connections);
                                        ws.settings.edit(&bookmark, window, cx);
                                        cx.notify();
                                    });
                                    window.activate_window();
                                });
                            },
                        )
                        .icon(IconName::Bookmark)
                        .small(),
                        None => win_action(
                            "server-add-bookmark",
                            crate::i18n::tr("加入书签"),
                            Look::Soft,
                            cx,
                            |this, w, cx| {
                                this.update_ws(cx, |ws, cx| ws.bookmark(w, cx));
                            },
                        )
                        .icon(IconName::Bookmark)
                        .small(),
                    }),
            )
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(stat_tile(
                        crate::i18n::tr("服务器名称"),
                        state.server.clone(),
                    ))
                    .child(stat_tile(
                        crate::i18n::tr("在线人数 / 频道"),
                        localized!(
                            "{} 人 · {} 频道",
                            "{} online · {} channels",
                            state.members.len(),
                            channels_count
                        ),
                    ))
                    .child(stat_tile(
                        crate::i18n::tr("我的角色"),
                        role_name(me.role).into(),
                    )),
            );

        if let Some(version) = ws.updates.server_version() {
            let mut build = column().gap_1().child(secondary(version));
            if owner {
                if let Some(status) = ws.updates.server_status() {
                    build = build.child(secondary(status));
                }
                let mut buttons = row().gap_2().flex_wrap().child(
                    win_action(
                        "server-update-check",
                        crate::i18n::tr("检查服务端更新"),
                        Look::Outline,
                        cx,
                        |this, _, cx| {
                            this.update_ws(cx, |ws, _| ws.update_owner_check(true));
                        },
                    )
                    .small()
                    .disabled(ws.updates.checking_server()),
                );
                if let Some(page) = ws.updates.server_release_page() {
                    build = build.child(secondary(crate::i18n::tr(
                        "请在服务器本机备份并升级；服务端变更前两位版本后，客户端须同步升级至同系列版本。",
                    )));
                    buttons = buttons.child(
                        win_action(
                            "server-update-page",
                            crate::i18n::tr("查看发布说明"),
                            Look::Soft,
                            cx,
                            move |_, _, cx| cx.open_url(&page),
                        )
                        .small(),
                    );
                }
                build = build.child(buttons);
            }
            overview = overview.child(build);
        }

        if let Some(pin) = ws.profile.pins.get(&ws.profile.address) {
            let pin_copy = pin.clone();
            overview = overview.child(
                row()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(WASH))
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(secondary(crate::i18n::tr("服务器证书指纹")))
                            .child(
                                div()
                                    .id("server-certificate-text")
                                    .role(gpui_kit::Role::Label)
                                    .aria_label(format!("{} {pin}", tr("服务器证书指纹")))
                                    .aria_value(pin.clone())
                                    .font_family("Consolas")
                                    .text_size(px(12.))
                                    .truncate()
                                    .child(pin.clone()),
                            ),
                    )
                    .child(
                        win_action(
                            "copy-server-pin",
                            crate::i18n::tr("复制"),
                            Look::Ghost,
                            cx,
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(pin_copy.clone()));
                            },
                        )
                        .small(),
                    ),
            );
        }

        let mut perm_card = card()
            .gap_3()
            .child(section_title(IconName::Shield, crate::i18n::tr("服主权限")));
        if owner {
            perm_card = perm_card.child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(badge(crate::i18n::tr("已领取服主权限"), GREEN, GREEN_BG))
                    .child(secondary(crate::i18n::tr(
                        "你可以管理频道、成员角色、服务器密码、消息策略与文件传输策略。",
                    ))),
            );
        } else {
            perm_card = perm_card
                .child(field_view(
                    crate::i18n::tr("服主令牌"),
                    Input::new(self.inputs.owner.as_ref().expect("owner input")),
                ))
                .child(secondary(crate::i18n::tr(
                    "首次启动自托管服务端时会在控制台生成服主令牌，领取后即可获得管理权限。",
                )))
                .child(row().child(win_action(
                    "owner-claim",
                    crate::i18n::tr("领取服主权限"),
                    Look::Primary,
                    cx,
                    |this, w, cx| {
                        let Some(input) = this.inputs.owner.clone() else {
                            return;
                        };
                        let token = input.read(cx).value().to_string();
                        let ok = this.workspace.update(cx, |ws, cx| {
                            let ok = ws.claim_owner_token(token);
                            cx.notify();
                            ok
                        });
                        if ok {
                            set(&input, "", w, cx);
                        }
                    },
                )));
        }

        let mut page = column()
            .gap_4()
            .child(page_heading(
                crate::i18n::tr("概览与访问"),
                crate::i18n::tr("查看服务器基本信息、证书指纹、服主权限和连接密码。"),
            ))
            .child(overview)
            .child(perm_card);

        if state.management || ws.has_saved_password(&ws.profile.address) {
            let required = state.password_required;
            let has_local_saved = ws.has_saved_password(&ws.profile.address);
            let can_remember = ws.can_remember_current_password();
            let confirming_remove = ws.confirm.as_deref() == Some("remove-server-password");
            let confirming_forget = ws.confirm.as_deref() == Some("forget-current-server-password");

            let mut pw_card = card().gap_3().child(
                row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(section_title(
                        IconName::KeyRound,
                        crate::i18n::tr("服务器连接密码"),
                    ))
                    .child(if required {
                        badge(crate::i18n::tr("已启用"), GREEN, GREEN_BG)
                    } else {
                        badge(crate::i18n::tr("未启用"), MUTED, CLOUD)
                    }),
            );

            if has_local_saved || required {
                let current_addr = ws.profile.address.clone();
                let mut local_row = row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .p_2p5()
                    .rounded_md()
                    .bg(rgb(WASH))
                    .child(
                        row()
                            .gap_2()
                            .flex_wrap()
                            .child(if has_local_saved {
                                badge(crate::i18n::tr("本机已保存密码"), GREEN, GREEN_BG)
                            } else {
                                badge(crate::i18n::tr("本机未保存密码"), MUTED, CLOUD)
                            })
                            .child(secondary(if has_local_saved {
                                crate::i18n::tr("下次连接此服务器时将自动使用已保存的密码。")
                            } else if can_remember {
                                crate::i18n::tr("可一键记住本次连接使用的密码。")
                            } else {
                                crate::i18n::tr("可在连接页输入密码后保存。")
                            })),
                    );
                if has_local_saved {
                    local_row = local_row.child(
                        row()
                            .gap_1()
                            .child(
                                win_action(
                                    "forget-current-server-password",
                                    if confirming_forget {
                                        crate::i18n::tr("确认清除")
                                    } else {
                                        crate::i18n::tr("清除本机密码")
                                    },
                                    if confirming_forget {
                                        Look::Danger
                                    } else {
                                        Look::Outline
                                    },
                                    cx,
                                    move |this, _, cx| {
                                        let addr = current_addr.clone();
                                        this.update_ws(cx, |ws, _| {
                                            if ws.confirm.as_deref()
                                                != Some("forget-current-server-password")
                                            {
                                                ws.confirm =
                                                    Some("forget-current-server-password".into());
                                                ws.inform(
                                                    crate::i18n::tr(
                                                        "再次点击将清除本机保存的当前服务器密码，不影响本次在线会话。",
                                                    )
                                                    .into(),
                                                );
                                                return;
                                            }
                                            ws.confirm = None;
                                            if ws.remove_saved_password(&addr) {
                                                ws.inform(
                                                    crate::i18n::tr("已清除本机保存的服务器密码")
                                                        .into(),
                                                );
                                            }
                                        });
                                    },
                                )
                                .small(),
                            )
                            .children(confirming_forget.then(|| {
                                win_action(
                                    "cancel-forget-current-server-password",
                                    crate::i18n::tr("取消"),
                                    Look::Ghost,
                                    cx,
                                    |this, _, cx| {
                                        this.update_ws(cx, |ws, _| {
                                            ws.confirm = None;
                                            ws.notice = None;
                                        });
                                    },
                                )
                                .small()
                            })),
                    );
                } else if can_remember {
                    local_row = local_row.child(
                        win_action(
                            "remember-current-server-password",
                            crate::i18n::tr("记住本次密码"),
                            Look::Soft,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.confirm = None;
                                    ws.remember_current_server_password();
                                });
                            },
                        )
                        .small(),
                    );
                }
                pw_card = pw_card.child(local_row);
            }

            if state.management && owner {
                pw_card = pw_card
                    .child(field_view(
                        crate::i18n::tr("新服务器密码"),
                        Input::new(self.inputs.new_server_password.as_ref().expect("pw input")),
                    ))
                    .child(secondary(crate::i18n::tr(
                        "密码仅适用于后续新连接。当前在线成员可以继续使用服务器。",
                    )))
                    .child(
                        row()
                            .gap_2()
                            .flex_wrap()
                            .child(win_action(
                                "save-server-password",
                                if required {
                                    crate::i18n::tr("更新密码")
                                } else {
                                    crate::i18n::tr("启用密码")
                                },
                                Look::Primary,
                                cx,
                                |this, w, cx| {
                                    let Some(input) = this.inputs.new_server_password.clone()
                                    else {
                                        return;
                                    };
                                    let val = input.read(cx).value().to_string();
                                    let ok = this.workspace.update(cx, |ws, cx| {
                                        let ok = ws.save_server_password_value(false, val);
                                        cx.notify();
                                        ok
                                    });
                                    if ok {
                                        set(&input, "", w, cx);
                                    }
                                },
                            ))
                            .children(required.then(|| {
                                win_action(
                                    "clear-server-password",
                                    if confirming_remove {
                                        crate::i18n::tr("确认移除密码")
                                    } else {
                                        crate::i18n::tr("移除密码")
                                    },
                                    Look::Danger,
                                    cx,
                                    |this, w, cx| {
                                        let input = this.inputs.new_server_password.clone();
                                        let ok = this.workspace.update(cx, |ws, cx| {
                                            let ok =
                                                ws.save_server_password_value(true, String::new());
                                            cx.notify();
                                            ok
                                        });
                                        if ok && let Some(input) = input {
                                            set(&input, "", w, cx);
                                        }
                                    },
                                )
                            }))
                            .children(confirming_remove.then(|| {
                                win_action(
                                    "cancel-server-password",
                                    crate::i18n::tr("取消"),
                                    Look::Ghost,
                                    cx,
                                    |this, _, cx| {
                                        this.update_ws(cx, |ws, _| {
                                            ws.confirm = None;
                                            ws.notice = None;
                                        });
                                    },
                                )
                            })),
                    );
            } else if state.management {
                pw_card = pw_card.child(secondary(crate::i18n::tr(
                    "仅服主可设置或移除服务器连接密码。",
                )));
            }
            page = page.child(pw_card);
        }

        if owner && let Some((_, input)) = &self.numeric.session_limit {
            let edit = input.clone();
            page = page.child(card().gap_3()
                .child(section_title(IconName::UsersRound, crate::i18n::tr("服务器在线人数上限")))
                .child(secondary(crate::i18n::tr(
                    "默认 64 人，可设为 1–2147483647。调低后不会断开现有连接，实际容量取决于带宽和硬件。"
                )))
                .child(row().gap_2()
                    .child(div().flex_1().child(Input::new(input).aria_label(tr("服务器人数上限")).id("server-max-sessions")))
                    .child(win_action("save-max-sessions", crate::i18n::tr("保存人数上限"),
                        Look::Primary, cx, move |this, _, cx| {
                            let raw = edit.read(cx).value().to_string();
                            this.update_ws(cx, |ws, _| ws.save_max_sessions(&raw));
                        }))));
        }

        if owner && let Some([name, icon, welcome]) = self.numeric.profile.as_ref() {
            let fields = [name.clone(), icon.clone(), welcome.clone()];
            page = page.child(
                card()
                    .gap_3()
                    .child(section_title(IconName::Info, tr("服务器资料")))
                    .child(
                        row()
                            .gap_2()
                            .child(
                                field_view(
                                    tr("服务器名称"),
                                    Input::new(name).aria_label(tr("服务器名称")),
                                )
                                .flex_1(),
                            )
                            .child(
                                field_view(
                                    tr("图标（文字或表情）"),
                                    Input::new(icon).aria_label(tr("图标（文字或表情）")),
                                )
                                .w(px(160.)),
                            ),
                    )
                    .child(field_view(
                        tr("欢迎语"),
                        Input::new(welcome).aria_label(tr("欢迎语")),
                    ))
                    .child(row().child(win_action(
                        "save-profile",
                        tr("保存服务器资料"),
                        Look::Primary,
                        cx,
                        move |this, _, cx| {
                            let [name, icon, welcome] = fields
                                .each_ref()
                                .map(|f| f.read(cx).value().trim().to_owned());
                            this.update_ws(cx, |ws, _| {
                                ws.request(
                                    Command::SetServerProfile {
                                        profile: pigeon_protocol::ServerProfile {
                                            name,
                                            icon,
                                            welcome,
                                        },
                                    },
                                    Some(FollowUp::Done(tr("服务器资料已更新"))),
                                )
                            });
                        },
                    ))),
            );
        }
        page
    }

    fn render_server_messaging(&self, ws: &Workspace, owner: bool, cx: &Context<Self>) -> Div {
        let Some(state) = ws.snapshot.as_ref() else {
            return column();
        };
        let policy = ws.chat_edit.unwrap_or(state.chat);
        let switches_data = [
            (
                0usize,
                crate::i18n::tr("文字频道"),
                crate::i18n::tr("持久保存消息记录与频道文件分享（服务器默认入口）。"),
                policy.text,
            ),
            (
                1,
                crate::i18n::tr("语音频道文字"),
                crate::i18n::tr("仅在当前语音频道在线转发临时文本，不落盘留存。"),
                policy.voice,
            ),
            (
                2,
                crate::i18n::tr("私聊消息"),
                crate::i18n::tr("允许在线成员之间发起一对一实时私聊。"),
                policy.direct,
            ),
            (
                3,
                crate::i18n::tr("历史消息搜索"),
                crate::i18n::tr("允许在文字频道中按关键词检索保留期内的历史消息。"),
                policy.search,
            ),
            (
                4,
                crate::i18n::tr("私聊离线留言"),
                crate::i18n::tr(
                    "对方离线时，允许成员在私聊中发送暂存服务器的离线消息（最多保留 7 天）。",
                ),
                policy.mail,
            ),
        ];

        let mut switches_card = card()
            .gap_1()
            .child(section_title(
                IconName::MessagesSquare,
                crate::i18n::tr("功能开关"),
            ))
            .child(secondary(localized!(
                "服务器硬性历史保留上限为 {} 天。",
                "Server retention cap · {} days.",
                state.history_days
            )));

        for (i, title, desc, checked) in switches_data {
            let ws_ent = self.workspace.clone();
            switches_card = switches_card.child(
                row()
                    .justify_between()
                    .gap_3()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().font_weight(FontWeight::MEDIUM).child(title))
                            .child(secondary(desc)),
                    )
                    .child(
                        Switch::new(("chat-toggle", i))
                            .accessibility_label(title)
                            .checked(checked)
                            .disabled(!owner || ((i == 4 || i == 0) && state.history_days == 0))
                            .on_click(move |&next, _, cx| {
                                ws_ent.update(cx, |ws, cx| {
                                    let p = ws.chat_edit.get_or_insert(policy);
                                    match i {
                                        0 => p.text = next,
                                        1 => p.voice = next,
                                        2 => p.direct = next,
                                        3 => p.search = next,
                                        _ => p.mail = next,
                                    }
                                    ws.confirm = None;
                                    cx.notify();
                                });
                            }),
                    ),
            );
        }

        let mut limits_card = card().gap_1().child(section_title(
            IconName::SlidersHorizontal,
            crate::i18n::tr("留存与频率限制"),
        ));

        for &spec in CHAT_LIMIT_SPECS {
            let mut spec = spec;
            if spec.key == "days" {
                spec.max = state.history_days.clamp(1, 90);
            }
            let value = read_chat_u16(policy, spec.key);
            let label = crate::i18n::tr(spec.label);
            let unit = display_unit(spec.unit);
            let err = self.numeric.chat_errors.get(spec.key).cloned();
            let conv = err
                .is_none()
                .then(|| conversion_hint(u32::from(value), spec.unit))
                .flatten();
            let control = if owner && let Some(input) = self.numeric.chat_fields.get(spec.key) {
                row()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .children(conv.map(|c| secondary(c).flex_shrink_0()))
                    .child(
                        div().w(px(108.)).child(
                            Input::new(input)
                                .aria_label(label)
                                .disabled(spec.key == "days" && state.history_days == 0)
                                .id(SharedString::from(format!("chat-input-{}", spec.key)))
                                .small(),
                        ),
                    )
                    .child(secondary(unit).w(px(36.)).flex_shrink_0())
            } else {
                row().items_center().gap_1().flex_shrink_0().child(badge(
                    format!("{value} {unit}"),
                    BLUE,
                    BLUE_BG,
                ))
            };
            limits_card = limits_card.child(
                column()
                    .gap_1()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        row()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                column()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(div().font_weight(FontWeight::MEDIUM).child(label))
                                    .child(secondary(localized!(
                                        "可设范围 {}–{} {}",
                                        "Range {}–{} {}",
                                        spec.min,
                                        spec.max,
                                        unit
                                    ))),
                            )
                            .child(control),
                    )
                    .children(err.map(|msg| {
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(RED))
                            .font_weight(FontWeight::MEDIUM)
                            .child(msg)
                    })),
            );
        }

        let mut page = column()
            .gap_4()
            .child(page_heading(
                crate::i18n::tr("消息与频道"),
                crate::i18n::tr("控制服务器文字聊天能力、消息历史留存与防刷屏速率。"),
            ))
            .child(switches_card)
            .child(limits_card);

        if owner {
            let chat_invalid = !self.numeric.chat_errors.is_empty() || policy.validate().is_err();
            let trim = !chat_invalid
                && (policy.days < state.chat.days || policy.per_channel < state.chat.per_channel);
            let warn = trim && ws.confirm.as_deref() != Some("chat-trim");
            page = page.child(
                card()
                    .gap_2()
                    .children(chat_invalid.then(|| {
                        secondary(crate::i18n::tr(
                            "部分数值格式或范围无效，请修正标红项后再保存。",
                        ))
                        .text_color(rgb(RED))
                    }))
                    .children(trim.then(|| {
                        secondary(crate::i18n::tr(
                            "降低保留上限会立即清理超限历史，无法恢复。",
                        ))
                        .text_color(rgb(RED))
                    }))
                    .child(
                        row()
                            .gap_2()
                            .justify_end()
                            .child(
                                win_action(
                                    "reset-chat",
                                    crate::i18n::tr("重置"),
                                    Look::Ghost,
                                    cx,
                                    |this, w, cx| {
                                        let live = this
                                            .workspace
                                            .read(cx)
                                            .snapshot
                                            .as_ref()
                                            .map(|s| s.chat);
                                        this.update_ws(cx, |ws, _| {
                                            ws.chat_edit = None;
                                            ws.confirm = None;
                                        });
                                        if let Some(chat) = live {
                                            this.sync_chat_inputs_to(chat, w, cx);
                                        }
                                    },
                                )
                                .disabled(
                                    ws.chat_edit.is_none() && self.numeric.chat_errors.is_empty(),
                                ),
                            )
                            .child(
                                win_action(
                                    "apply-chat",
                                    if trim && !warn {
                                        crate::i18n::tr("确认清理并应用")
                                    } else {
                                        crate::i18n::tr("应用消息策略")
                                    },
                                    Look::Primary,
                                    cx,
                                    move |this, _, cx| {
                                        if !this.numeric.chat_errors.is_empty()
                                            || policy.validate().is_err()
                                        {
                                            return;
                                        }
                                        this.update_ws(cx, |ws, _| {
                                            if warn {
                                                ws.confirm = Some("chat-trim".into());
                                                return;
                                            }
                                            ws.confirm = None;
                                            ws.request(
                                                Command::ConfigureChat { policy },
                                                Some(FollowUp::Done(tr("消息策略已保存"))),
                                            );
                                            ws.chat_edit = None;
                                        });
                                    },
                                )
                                .disabled(ws.chat_edit.is_none() || chat_invalid),
                            ),
                    ),
            );
        }

        page
    }

    fn render_server_files(&self, ws: &Workspace, owner: bool, cx: &Context<Self>) -> Div {
        let Some(live_policy) = ws.files.policy.as_ref() else {
            return column()
                .gap_4()
                .child(page_heading(
                    crate::i18n::tr("文件传输"),
                    crate::i18n::tr("管理服务器文件能力、本机接收隐私与实时流量监控。"),
                ))
                .child(card().child(secondary(crate::i18n::tr(
                    "当前服务器未协商文件能力，或文件服务暂不可用。",
                ))));
        };

        let policy = ws.files.edit.as_ref().unwrap_or(live_policy);

        // Top summary & emergency bar
        let status_badge = if !live_policy.enabled {
            badge(crate::i18n::tr("文件服务已关闭"), MUTED, CLOUD)
        } else if live_policy.paused {
            badge(crate::i18n::tr("流量已暂停"), RED, RED_BG)
        } else {
            badge(crate::i18n::tr("文件服务已开启"), GREEN, GREEN_BG)
        };

        let admin = ws.admin();
        let mut header_bar = card().gap_2p5().child(
            row()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(status_badge)
                        .children(admin.then(|| {
                            secondary(localized!(
                                "策略版本 v{}",
                                "Policy v{}",
                                live_policy.revision
                            ))
                        })),
                )
                .children(admin.then(|| {
                    row()
                        .gap_1p5()
                        .flex_wrap()
                        .child(
                            win_action(
                                "inspect-files",
                                crate::i18n::tr("刷新监控"),
                                Look::Outline,
                                cx,
                                |this, _, cx| {
                                    this.update_ws(cx, |ws, _| {
                                        ws.file_request(FileRequest::Inspect)
                                    });
                                },
                            )
                            .icon(IconName::RefreshCw)
                            .small(),
                        )
                        .children(owner.then(|| {
                            win_action(
                                "stop-jobs",
                                crate::i18n::tr("停止全部任务"),
                                Look::Outline,
                                cx,
                                |this, _, cx| {
                                    this.update_ws(cx, |ws, _| {
                                        ws.file_request(FileRequest::StopAll)
                                    });
                                },
                            )
                            .small()
                            .disabled(!live_policy.enabled)
                        }))
                        .children(owner.then(|| {
                            win_action(
                                "stop-files",
                                crate::i18n::tr("紧急关闭"),
                                Look::Danger,
                                cx,
                                |this, _, cx| {
                                    this.update_ws(cx, |ws, _| {
                                        if let Some(mut p) = ws.files.policy.clone() {
                                            p.enabled = false;
                                            ws.apply_files_policy(p);
                                        }
                                    });
                                },
                            )
                            .small()
                            .disabled(!live_policy.enabled)
                        }))
                })),
        );

        let cap = |label: &'static str, on: bool| {
            if on {
                badge(label, GREEN, GREEN_BG)
            } else {
                badge(label, MUTED, CLOUD)
            }
        };
        let simple = owner && self.file_tab == FileTab::Channels;
        if admin && !simple {
            header_bar = header_bar.child(
                row()
                    .gap_1p5()
                    .flex_wrap()
                    .child(cap(
                        crate::i18n::tr("局域网直连"),
                        live_policy.enabled && live_policy.lan,
                    ))
                    .child(cap(
                        crate::i18n::tr("公网直连"),
                        live_policy.enabled && live_policy.public,
                    ))
                    .child(cap(
                        crate::i18n::tr("在线中转"),
                        live_policy.enabled && live_policy.relay,
                    ))
                    .child(cap(
                        crate::i18n::tr("服务器留存"),
                        live_policy.enabled && live_policy.store,
                    ))
                    .child(cap(
                        crate::i18n::tr("留存下载"),
                        live_policy.enabled && live_policy.downloads,
                    ))
                    .child(cap(
                        crate::i18n::tr("离线投递"),
                        live_policy.enabled && live_policy.offline,
                    )),
            );
        }
        let mut page = column()
            .gap_3()
            .child(page_heading(
                crate::i18n::tr("文件传输"),
                if !admin {
                    crate::i18n::tr("管理本机文件接收隐私设置。")
                } else if simple {
                    crate::i18n::tr("设置文字频道允许的附件类型和单文件上限。")
                } else {
                    crate::i18n::tr(
                        "按功能分区配置传输途径、带宽配额、存储留存、权限限制与实时监控。",
                    )
                },
            ))
            .child(header_bar);

        if owner {
            let tabs = [
                (
                    FileTab::General,
                    crate::i18n::tr("常规与途径"),
                    IconName::SlidersHorizontal,
                ),
                (
                    FileTab::Bandwidth,
                    crate::i18n::tr("带宽与并发"),
                    IconName::Activity,
                ),
                (
                    FileTab::Storage,
                    crate::i18n::tr("容量与留存"),
                    IconName::Folder,
                ),
                (
                    FileTab::Permissions,
                    crate::i18n::tr("权限与限制"),
                    IconName::Shield,
                ),
                (FileTab::Monitor, crate::i18n::tr("实时监控"), IconName::Eye),
                (
                    FileTab::R2,
                    crate::i18n::tr("R2 对象存储"),
                    IconName::Folder,
                ),
            ];
            let tab_bar = row()
                .gap_1()
                .p_1()
                .rounded_lg()
                .bg(rgb(CLOUD))
                .border_1()
                .border_color(rgb(LINE))
                .flex_wrap()
                .children(tabs.into_iter().enumerate().map(|(i, (tab, label, sym))| {
                    let active = self.file_tab == tab;
                    win_action(
                        ("file-tab", i),
                        label,
                        if active { Look::Primary } else { Look::Ghost },
                        cx,
                        move |this, _, cx| {
                            this.file_tab = tab;
                            if matches!(tab, FileTab::Monitor | FileTab::R2) {
                                this.update_ws(cx, |ws, _| {
                                    ws.file_request(FileRequest::Inspect);
                                });
                            }
                        },
                    )
                    .icon(sym)
                    .small()
                }));
            page = page.children(ws.tools().is_some_and(|t| t.channel_media).then(|| {
                row()
                    .gap_2()
                    .child(
                        win_action(
                            "channel-files",
                            crate::i18n::tr("文字频道附件"),
                            if self.file_tab == FileTab::Channels {
                                Look::Primary
                            } else {
                                Look::Ghost
                            },
                            cx,
                            |this, _, _| this.file_tab = FileTab::Channels,
                        )
                        .small(),
                    )
                    .child(
                        win_action(
                            "advanced-files",
                            crate::i18n::tr("高级传输设置"),
                            if self.file_tab != FileTab::Channels {
                                Look::Primary
                            } else {
                                Look::Ghost
                            },
                            cx,
                            |this, _, _| this.file_tab = FileTab::General,
                        )
                        .small(),
                    )
            }));
            if self.file_tab != FileTab::Channels {
                page = page.child(tab_bar);
            }
        } else if admin {
            let tabs = [
                (
                    FileTab::General,
                    crate::i18n::tr("本机接收隐私"),
                    IconName::Shield,
                ),
                (FileTab::Monitor, crate::i18n::tr("实时监控"), IconName::Eye),
            ];
            let tab_bar = row()
                .gap_1()
                .p_1()
                .rounded_lg()
                .bg(rgb(CLOUD))
                .border_1()
                .border_color(rgb(LINE))
                .flex_wrap()
                .children(tabs.into_iter().enumerate().map(|(i, (tab, label, sym))| {
                    let active = if self.file_tab == FileTab::Monitor {
                        tab == FileTab::Monitor
                    } else {
                        tab == FileTab::General
                    };
                    win_action(
                        ("admin-file-tab", i),
                        label,
                        if active { Look::Primary } else { Look::Ghost },
                        cx,
                        move |this, _, cx| {
                            this.file_tab = tab;
                            if tab == FileTab::Monitor {
                                this.update_ws(cx, |ws, _| {
                                    ws.file_request(FileRequest::Inspect);
                                });
                            }
                        },
                    )
                    .icon(sym)
                    .small()
                }));
            page = page.child(tab_bar);
        }

        let active_tab = if owner {
            self.file_tab
        } else if admin && self.file_tab == FileTab::Monitor {
            FileTab::Monitor
        } else {
            FileTab::General
        };

        let body = match active_tab {
            FileTab::Channels => self.render_channel_media(ws, policy, cx),
            FileTab::General => self.render_files_general(ws, policy, owner, cx),
            FileTab::Bandwidth => self.render_files_bandwidth(policy),
            FileTab::Storage => self.render_files_storage(ws, policy),
            FileTab::Permissions => self.render_files_permissions(policy, cx),
            FileTab::Monitor => self.render_files_monitor(ws, owner, cx),
            FileTab::R2 => self.render_r2(ws, cx),
        };

        page.child(crate::motion::fade_in(
            body,
            ("tab-enter", active_tab as usize),
        ))
    }

    fn render_channel_media(&self, ws: &Workspace, p: &Policy, cx: &Context<Self>) -> Div {
        let m = p.channel_media.unwrap_or_default();
        let mut panel = card()
            .gap_2()
            .child(section_title(
                IconName::Image,
                crate::i18n::tr("文字频道附件"),
            ))
            .child(secondary(localized!(
                "最多保留 {} 小时。图片、视频和通用文件均支持手动输入 1–4096 MiB；开启通用文件时，其上限不得小于已启用的图片或视频上限。",
                "Stored for up to {} hours. Images, videos and general files accept 1–4096 MiB; when enabled, general file limit must be ≥ image and video limits.",
                p.hours
            )));
        if p.channel_media.is_none() && p.enabled && p.channel {
            panel = panel.child(secondary(crate::i18n::tr(
                "当前沿用高级设置。更改下方选项后，频道将仅允许所选类型，统一由服务器留存。",
            )));
        }
        if ws
            .snapshot
            .as_ref()
            .is_some_and(|s| s.history_days == 0 || !s.chat.text)
        {
            panel = panel.child(
                secondary(crate::i18n::tr("请先启用文字频道和服务器历史留存")).text_color(rgb(RED)),
            );
        }
        for (id, key, title, hint, enabled, spec) in [
            (
                "room-images",
                "room.images",
                crate::i18n::tr("图片"),
                crate::i18n::tr("自动加载小图，超过限制时按通用文件处理"),
                m.images,
                ROOM_IMAGE_SPEC,
            ),
            (
                "room-videos",
                "room.videos",
                crate::i18n::tr("视频"),
                crate::i18n::tr("提供视频预览，超过限制时按通用文件处理"),
                m.videos,
                ROOM_VIDEO_SPEC,
            ),
            (
                "room-files",
                "room.files",
                crate::i18n::tr("通用文件"),
                crate::i18n::tr("包括音频、文档和超限媒体。禁用的媒体类型不能发送。"),
                m.files,
                ROOM_FILE_SPEC,
            ),
        ] {
            panel = panel.child(self.file_switch_row(id, key, title, hint, enabled));
            if enabled {
                panel = panel.child(self.file_limit_row(p, &spec));
            }
        }
        if p.channel_media.is_some() {
            panel = panel.child(
                win_action(
                    "legacy-channel-files",
                    crate::i18n::tr("改用高级设置中的频道策略"),
                    Look::Ghost,
                    cx,
                    |this, w, cx| {
                        this.reset_room_media_inputs(w, cx);
                        this.update_ws(cx, |ws, _| {
                            mutate_policy_draft(ws, |p| p.channel_media = None)
                        })
                    },
                )
                .small(),
            );
        }
        panel
    }

    fn render_files_general(
        &self,
        ws: &Workspace,
        policy: &Policy,
        owner: bool,
        cx: &Context<Self>,
    ) -> Div {
        let privacy_mode = ws.privacy();
        let privacy_options = [
            (0u8, crate::i18n::tr("逐次确认"), IconName::Shield),
            (1, crate::i18n::tr("仅收藏联系人直连"), IconName::Star),
            (2, crate::i18n::tr("禁止直连"), IconName::LockKeyhole),
            (3, crate::i18n::tr("拒收私聊附件"), IconName::Ban),
        ];

        let privacy_card = card()
            .gap_2p5()
            .child(section_title(
                IconName::Shield,
                crate::i18n::tr("本机接收隐私"),
            ))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .children(privacy_options.into_iter().map(|(mode, label, sym)| {
                        let active = privacy_mode == mode;
                        win_action(
                            ("privacy", mode as usize),
                            label,
                            if active { Look::Soft } else { Look::Outline },
                            cx,
                            move |this, _, cx| {
                                this.update_ws(cx, |ws, _| ws.apply_file_privacy(mode));
                            },
                        )
                        .icon(sym)
                        .small()
                    })),
            )
            .child(secondary(localized!(
                "{} 按当前服务器与身份独立记忆。",
                "{} Saved per server and identity.",
                privacy_hint(privacy_mode)
            )));

        let mut container = column().gap_3().child(privacy_card);
        if !owner {
            return container;
        }

        // Master switches & quick scenario presets
        let master_card = card()
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(section_title(
                        IconName::Power,
                        crate::i18n::tr("总控与快捷预设"),
                    ))
                    .child(
                        row()
                            .gap_1p5()
                            .flex_wrap()
                            .child(
                                win_action(
                                    "preset-direct-only",
                                    crate::i18n::tr("仅直连模式"),
                                    Look::Soft,
                                    cx,
                                    |this, w, cx| {
                                        this.reset_room_media_inputs(w, cx);
                                        this.update_ws(cx, |ws, _| {
                                            mutate_policy_draft(ws, |p| {
                                                p.enabled = true;
                                                p.channel_media = None;
                                                p.paused = false;
                                                p.lan = true;
                                                p.public = true;
                                                p.relay = false;
                                                p.store = false;
                                                p.downloads = false;
                                                p.offline = false;
                                            });
                                        });
                                    },
                                )
                                .small(),
                            )
                            .child(
                                win_action(
                                    "preset-direct-relay",
                                    crate::i18n::tr("直连 + 中转"),
                                    Look::Outline,
                                    cx,
                                    |this, w, cx| {
                                        this.reset_room_media_inputs(w, cx);
                                        this.update_ws(cx, |ws, _| {
                                            mutate_policy_draft(ws, |p| {
                                                p.enabled = true;
                                                p.channel_media = None;
                                                p.paused = false;
                                                p.lan = true;
                                                p.public = true;
                                                p.relay = true;
                                                p.store = false;
                                                p.downloads = false;
                                                p.offline = false;
                                            });
                                        });
                                    },
                                )
                                .small(),
                            )
                            .child(
                                win_action(
                                    "preset-full-store",
                                    crate::i18n::tr("完整模式（含留存）"),
                                    Look::Outline,
                                    cx,
                                    |this, w, cx| {
                                        this.reset_room_media_inputs(w, cx);
                                        this.update_ws(cx, |ws, _| {
                                            mutate_policy_draft(ws, |p| {
                                                p.enabled = true;
                                                p.channel_media = None;
                                                p.paused = false;
                                                p.lan = true;
                                                p.public = true;
                                                p.relay = true;
                                                p.store = true;
                                                p.downloads = true;
                                                p.offline = true;
                                                p.images = true;
                                                p.videos = true;
                                                p.documents = true;
                                                p.previews = true;
                                            });
                                        });
                                    },
                                )
                                .small(),
                            ),
                    ),
            )
            .child(self.file_switch_row(
                "file-sw-enabled",
                "enabled",
                crate::i18n::tr("启用文件总开关"),
                crate::i18n::tr("关闭后立即取消进行中的传输，已留存文件按原周期过期回收。"),
                policy.enabled,
            ))
            .child(self.file_switch_row(
                "file-sw-paused",
                "paused",
                crate::i18n::tr("暂停服务器文件流量"),
                crate::i18n::tr("临时冻结服务器中转和留存读写，不影响已配置参数。"),
                policy.paused,
            ));

        let routes_card = card()
            .gap_1()
            .child(section_title(
                IconName::ArrowRightLeft,
                crate::i18n::tr("传输途径"),
            ))
            .child(self.file_switch_row(
                "file-sw-lan",
                "lan",
                crate::i18n::tr("局域网直连"),
                crate::i18n::tr("同一局域网成员之间点对点传输，不占用服务器出口。"),
                policy.lan,
            ))
            .child(self.file_switch_row(
                "file-sw-public",
                "public",
                crate::i18n::tr("公网直连"),
                crate::i18n::tr("允许公网成员点对点直连传输大文件。"),
                policy.public,
            ))
            .child(self.file_switch_row(
                "file-sw-relay",
                "relay",
                crate::i18n::tr("在线中转"),
                crate::i18n::tr("一对一经服务器流式转发，不写入服务器磁盘。"),
                policy.relay,
            ))
            .child(self.file_switch_row(
                "file-sw-store",
                "store",
                crate::i18n::tr("新增服务器留存"),
                crate::i18n::tr("允许将附件上传到服务器暂存，供频道或离线下载。"),
                policy.store,
            ))
            .child(self.file_switch_row(
                "file-sw-downloads",
                "downloads",
                crate::i18n::tr("已有留存下载"),
                crate::i18n::tr("允许成员下载服务器上已存的附件（可独立于新增留存关闭）。"),
                policy.downloads,
            ))
            .child(self.file_switch_row(
                "file-sw-offline",
                "offline",
                crate::i18n::tr("离线投递"),
                crate::i18n::tr("对方离线时先暂存到服务器，上线后自动可见。"),
                policy.offline,
            ));

        let scope_card = card()
            .gap_1()
            .child(section_title(
                IconName::File,
                crate::i18n::tr("场景与媒体类型"),
            ))
            .child(self.file_switch_row(
                "file-sw-channel",
                "channel",
                crate::i18n::tr("文字频道分享"),
                crate::i18n::tr("允许在文字频道中发送与共享附件。"),
                policy.channel,
            ))
            .child(self.file_switch_row(
                "file-sw-private",
                "private",
                crate::i18n::tr("私聊文件"),
                crate::i18n::tr("允许在一对一私聊中发送附件。"),
                policy.private,
            ))
            .child(self.file_switch_row(
                "file-sw-images",
                "images",
                crate::i18n::tr("图片"),
                crate::i18n::tr("允许发送常见图片格式。"),
                policy.images,
            ))
            .child(self.file_switch_row(
                "file-sw-videos",
                "videos",
                crate::i18n::tr("视频"),
                crate::i18n::tr("允许发送视频文件。"),
                policy.videos,
            ))
            .child(self.file_switch_row(
                "file-sw-documents",
                "documents",
                crate::i18n::tr("其他文件"),
                crate::i18n::tr("允许发送文档、压缩包等其他类型文件。"),
                policy.documents,
            ))
            .child(self.file_switch_row(
                "file-sw-large",
                "large",
                crate::i18n::tr("大文件传输"),
                crate::i18n::tr("允许发送超过大文件分界线的附件（需在线点对点或中转）。"),
                policy.large,
            ))
            .child(self.file_switch_row(
                "file-sw-previews",
                "previews",
                crate::i18n::tr("本机媒体预览"),
                crate::i18n::tr("允许客户端下载安全尺寸内的图片/视频缩略图和本地预览。"),
                policy.previews,
            ));

        container = container
            .child(master_card)
            .child(routes_card)
            .child(scope_card);
        container
    }

    fn render_files_bandwidth(&self, policy: &Policy) -> Div {
        let mut global_card = card()
            .gap_1()
            .child(section_title(
                IconName::Activity,
                crate::i18n::tr("语音保护与全服带宽"),
            ))
            .child(self.file_switch_row(
                "file-sw-protect-voice",
                "protect_voice",
                crate::i18n::tr("语音优先保护"),
                crate::i18n::tr("按通话负载限制文件传输。通话中使用 QUIC 回退时始终保护语音。"),
                policy.protect_voice,
            ));
        for spec in GLOBAL_BW_SPECS {
            global_card = global_card.child(self.file_limit_row(policy, spec));
        }

        let mut user_card = card().gap_1().child(section_title(
            IconName::UsersRound,
            crate::i18n::tr("个人与直连限速"),
        ));
        for spec in USER_BW_SPECS {
            user_card = user_card.child(self.file_limit_row(policy, spec));
        }

        let mut conc_card = card().gap_1().child(section_title(
            IconName::Layers,
            crate::i18n::tr("并发与调度时长"),
        ));
        for spec in CONCURRENCY_SPECS {
            conc_card = conc_card.child(self.file_limit_row(policy, spec));
        }

        column()
            .gap_3()
            .child(global_card)
            .child(user_card)
            .child(conc_card)
    }

    fn render_files_storage(&self, ws: &Workspace, policy: &Policy) -> Div {
        let affected = ws.files.activity.as_ref().map_or(0, |a| {
            a.tasks
                .iter()
                .filter(|t| {
                    t.size
                        > mib(match t.route {
                            Route::Direct => policy.direct_mib,
                            Route::Relay => policy.relay_mib,
                            _ => policy.store_mib,
                        })
                })
                .count()
        });

        let mut size_card = card().gap_1().child(section_title(
            IconName::File,
            crate::i18n::tr("单文件体积限制"),
        ));
        for spec in SIZE_SPECS {
            size_card = size_card.child(self.file_limit_row(policy, spec));
        }
        let ws_finish = self.workspace.clone();
        size_card = size_card.child(
            row()
                .justify_between()
                .gap_3()
                .py_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(crate::i18n::tr("调小上限时允许进行中的任务完成")),
                        )
                        .child(secondary(localized!(
                            "上次刷新时有 {affected} 项进行中任务超过草稿体积上限。",
                            "{affected} active tasks exceeded the draft limit at last refresh."
                        ))),
                )
                .child(
                    Switch::new("existing-tasks")
                        .accessibility_label(tr("调小上限时允许进行中的任务完成"))
                        .checked(ws.files.finish_existing)
                        .on_click(move |&next, _, cx| {
                            ws_finish.update(cx, |ws, cx| {
                                ws.files.finish_existing = next;
                                cx.notify();
                            });
                        }),
                ),
        );

        let mut quota_card = card().gap_1().child(section_title(
            IconName::Folder,
            crate::i18n::tr("空间与数量配额"),
        ));
        for spec in QUOTA_SPECS {
            quota_card = quota_card.child(self.file_limit_row(policy, spec));
        }

        let mut retention_card = card()
            .gap_1()
            .child(section_title(
                IconName::Clock,
                crate::i18n::tr("留存周期与自动清理"),
            ))
            .child(self.file_switch_row(
                "file-sw-auto-clean",
                "auto_clean",
                crate::i18n::tr("容量高水位自动清理"),
                crate::i18n::tr("关闭后仍会执行硬容量上限和文件到期清理。"),
                policy.auto_clean,
            ));
        for spec in RETENTION_SPECS {
            retention_card = retention_card.child(self.file_limit_row(policy, spec));
        }

        column()
            .gap_3()
            .child(size_card)
            .child(quota_card)
            .child(retention_card)
    }

    fn render_files_permissions(&self, policy: &Policy, cx: &Context<Self>) -> Div {
        let role_rows = [
            (
                "send_role",
                crate::i18n::tr("发送文件最低角色"),
                policy.send_role,
                &[Role::Guest, Role::Member, Role::Admin, Role::Owner][..],
            ),
            (
                "receive_role",
                crate::i18n::tr("接收文件最低角色"),
                policy.receive_role,
                &[Role::Guest, Role::Member, Role::Admin, Role::Owner][..],
            ),
            (
                "manage_role",
                crate::i18n::tr("管理他人文件最低角色"),
                policy.manage_role,
                &[Role::Admin, Role::Owner][..],
            ),
        ];

        let mut role_card = card().gap_1().child(section_title(
            IconName::UsersRound,
            crate::i18n::tr("角色准入门槛"),
        ));

        for (row_idx, (key, label, active_role, options)) in role_rows.into_iter().enumerate() {
            role_card = role_card.child(
                row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(div().font_weight(FontWeight::MEDIUM).child(label))
                    .child(
                        row()
                            .gap_1()
                            .flex_wrap()
                            .children(options.iter().enumerate().map(|(opt_idx, &r)| {
                                win_action(
                                    ("file-role-opt", row_idx * 8 + opt_idx),
                                    role_name(r),
                                    if active_role == r {
                                        Look::Soft
                                    } else {
                                        Look::Outline
                                    },
                                    cx,
                                    move |this, _, cx| {
                                        this.update_ws(cx, |ws, _| {
                                            set_policy_key(
                                                ws,
                                                key,
                                                serde_json::to_value(r).unwrap(),
                                            );
                                        });
                                    },
                                )
                                .small()
                            })),
                    ),
            );
        }

        let mut deny_card = card()
            .gap_3()
            .child(section_title(
                IconName::Ban,
                crate::i18n::tr("精细禁止规则"),
            ))
            .child(secondary(crate::i18n::tr(
                "填写身份指纹、#频道数字 ID、或角色名（访客 / 成员 / 管理员 / 服主）；留空表示对全服生效。",
            )))
            .child(Input::new(
                self.inputs.file_subject.as_ref().expect("file subject"),
            ))
            .child(
                row().gap_1p5().flex_wrap().children(
                    RIGHTS.iter().enumerate().map(|(i, &(right, label))| {
                        let label = crate::i18n::tr(label);
                        win_action(
                            ("deny-file", i),
                            localized!("禁{label}", "Deny {label}"),
                            Look::Outline,
                            cx,
                            move |this, _, cx| {
                                let Some(input) = this.inputs.file_subject.clone() else {
                                    return;
                                };
                                let name = input.read(cx).value().trim().to_owned();
                                let mut deny = Deny {
                                    member: None,
                                    role: None,
                                    channel: None,
                                    rights: vec![right],
                                };
                                if valid_digest(&name) {
                                    deny.member = Some(name);
                                } else if let Some(id) =
                                    name.strip_prefix('#').and_then(|s| s.parse().ok())
                                {
                                    deny.channel = Some(id);
                                } else if !name.is_empty() {
                                    deny.role =
                                        [Role::Guest, Role::Member, Role::Admin, Role::Owner]
                                            .into_iter()
                                            .find(|r| role_name(*r) == name);
                                    if deny.role.is_none() {
                                        this.update_ws(cx, |ws, _| {
                                            ws.inform(
                                                crate::i18n::tr("请检查身份指纹、#频道ID 或角色名")
                                                    .into(),
                                            );
                                        });
                                        return;
                                    }
                                }
                                this.update_ws(cx, |ws, _| {
                                    mutate_policy_draft(ws, |p| {
                                        if !p.deny.contains(&deny) {
                                            p.deny.push(deny);
                                        }
                                    });
                                });
                            },
                        )
                        .small()
                    }),
                ),
            );

        if policy.deny.is_empty() {
            deny_card = deny_card.child(secondary(crate::i18n::tr("当前没有额外的禁止规则。")));
        } else {
            let mut rules = column().gap_1();
            for (i, d) in policy.deny.iter().enumerate() {
                let target_label = d
                    .member
                    .clone()
                    .or_else(|| d.channel.map(|r| format!("#{r}")))
                    .or_else(|| d.role.map(|r| role_name(r).to_string()))
                    .unwrap_or_else(|| crate::i18n::tr("全服").into());
                let rights_label = RIGHTS
                    .iter()
                    .filter(|(r, _)| d.rights.contains(r))
                    .map(|(_, label)| crate::i18n::tr(label))
                    .collect::<Vec<_>>()
                    .join("、");
                rules = rules.child(
                    row()
                        .justify_between()
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .rounded_md()
                        .bg(rgb(WASH))
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(
                            row()
                                .gap_2()
                                .flex_1()
                                .min_w_0()
                                .child(badge(
                                    localized!("禁{rights_label}", "Deny {rights_label}"),
                                    RED,
                                    RED_BG,
                                ))
                                .child(div().flex_1().min_w_0().truncate().child(target_label)),
                        )
                        .child(
                            win_action(
                                ("undo-deny", i),
                                crate::i18n::tr("移除"),
                                Look::Ghost,
                                cx,
                                move |this, _, cx| {
                                    this.update_ws(cx, |ws, _| {
                                        mutate_policy_draft(ws, |p| {
                                            if i < p.deny.len() {
                                                p.deny.remove(i);
                                            }
                                        });
                                    });
                                },
                            )
                            .small(),
                        ),
                );
            }
            deny_card = deny_card.child(rules);
        }

        column().gap_3().child(role_card).child(deny_card)
    }

    fn render_files_monitor(&self, ws: &Workspace, owner: bool, cx: &Context<Self>) -> Div {
        let Some(a) = ws.files.activity.as_ref() else {
            return card().gap_2().child(secondary(crate::i18n::tr(
                "尚未获取到监控数据，请点击上方「刷新监控」。",
            )));
        };

        let kpi_row = row()
            .gap_3()
            .flex_wrap()
            .items_stretch()
            .child(kpi_card(
                IconName::Activity,
                crate::i18n::tr("实时吞吐"),
                localized!(
                    "文件 {:.1} / {:.1} KiB/s",
                    "Files {:.1} / {:.1} KiB/s",
                    a.file_in as f64 / 1024.,
                    a.file_out as f64 / 1024.
                ),
                vec![
                    localized!(
                        "语音收发：{:.1} / {:.1} KiB/s",
                        "Voice in/out · {:.1} / {:.1} KiB/s",
                        a.voice_in as f64 / 1024.,
                        a.voice_out as f64 / 1024.
                    ),
                    localized!(
                        "有效限速：{} / {} kbps（{}）",
                        "Effective · {} / {} kbps ({})",
                        a.effective_in,
                        a.effective_out,
                        crate::i18n::system(&a.reason)
                    ),
                ],
            ))
            .child(kpi_card(
                IconName::ArrowUpDown,
                crate::i18n::tr("累计流量"),
                localized!(
                    "今日 {} / {}",
                    "Today {} / {}",
                    fmt_bytes(a.day_in),
                    fmt_bytes(a.day_out)
                ),
                vec![
                    localized!(
                        "当月收发：{} / {}",
                        "Month · {} / {}",
                        fmt_bytes(a.month_in),
                        fmt_bytes(a.month_out)
                    ),
                    localized!(
                        "会话 QUIC：{} / {}",
                        "QUIC · {} / {}",
                        fmt_bytes(a.session_rx),
                        fmt_bytes(a.session_tx)
                    ),
                ],
            ))
            .child(kpi_card(
                IconName::Folder,
                crate::i18n::tr("存储占用"),
                localized!("{} 项 · {}", "{} files · {}", a.count, fmt_bytes(a.used)),
                vec![
                    localized!("预留空间：{}", "Reserved · {}", fmt_bytes(a.reserved)),
                    localized!(
                        "磁盘剩余：{}",
                        "Disk free · {}",
                        a.free
                            .map(fmt_bytes)
                            .unwrap_or_else(|| crate::i18n::tr("未知").into())
                    ),
                ],
            ));

        let mut tasks_card = card()
            .gap_2()
            .child(section_title(
                IconName::ArrowRightLeft,
                crate::i18n::tr("进行中的传输任务"),
            ))
            .child(secondary(crate::i18n::tr(
                "直连进度由客户端上报。撤销授权后官方客户端会立即停传。",
            )));
        if a.tasks.is_empty() {
            tasks_card =
                tasks_card.child(secondary(crate::i18n::tr("当前没有活跃的文件传输任务。")));
        } else {
            for (i, t) in a.tasks.iter().enumerate() {
                let ticket = t.ticket;
                let user = t.user.clone();
                tasks_card = tasks_card.child(
                    row()
                        .justify_between()
                        .gap_2()
                        .flex_wrap()
                        .px_2p5()
                        .py_2()
                        .rounded_md()
                        .bg(rgb(WASH))
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(
                            row()
                                .gap_2()
                                .flex_1()
                                .min_w_0()
                                .child(badge(crate::i18n::tr(t.route.label()), BLUE, BLUE_BG))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.))
                                        .child(format!(
                                            "{} · {} / {} · {}",
                                            ws.member(&t.user)
                                                .map(|m| m.name.clone())
                                                .unwrap_or_else(|| {
                                                    if owner {
                                                        t.user.chars().take(8).collect::<String>()
                                                    } else if pigeon_protocol::files::valid_digest(
                                                        &t.user,
                                                    ) {
                                                        crate::i18n::tr("成员").into()
                                                    } else {
                                                        t.user.clone()
                                                    }
                                                }),
                                            fmt_bytes(t.done),
                                            fmt_bytes(t.size),
                                            crate::i18n::system(&t.state)
                                        )),
                                ),
                        )
                        .children(owner.then(|| {
                            row()
                                .gap_1()
                                .child(
                                    win_action(
                                        ("force-stop", i),
                                        crate::i18n::tr("停传"),
                                        Look::Danger,
                                        cx,
                                        move |this, _, cx| {
                                            this.update_ws(cx, |ws, _| {
                                                ws.file_request(FileRequest::Cancel { ticket });
                                            });
                                        },
                                    )
                                    .small(),
                                )
                                .child(
                                    win_action(
                                        ("limit-user", i),
                                        crate::i18n::tr("限制此人"),
                                        Look::Outline,
                                        cx,
                                        move |this, w, cx| {
                                            if let Some(input) = this.inputs.file_subject.clone() {
                                                set(&input, &user, w, cx);
                                            }
                                            this.file_tab = FileTab::Permissions;
                                        },
                                    )
                                    .small(),
                                )
                        })),
                );
            }
        }

        let mut clean_card = card().gap_2().child(section_title(
            IconName::Trash,
            crate::i18n::tr("存储空间清理"),
        ));
        if let Some(plan) = &ws.files.clean {
            clean_card = clean_card.child(secondary(localized!(
                "将永久清理 {} 项，共 {}。正在下载的文件已跳过。",
                "Permanently delete {} items totaling {}. Active downloads skipped.",
                plan.len(),
                fmt_bytes(plan.iter().map(|(_, n)| n).sum())
            )));
            for (id, n) in plan.iter().take(20) {
                clean_card = clean_card.child(
                    secondary(format!("{} · {}", id.simple(), fmt_bytes(*n)))
                        .font_family("Consolas"),
                );
            }
            if plan.len() > 20 {
                clean_card = clean_card.child(secondary(localized!(
                    "以及其余 {} 项…",
                    "and {} more…",
                    plan.len() - 20
                )));
            }
            clean_card = clean_card.child(
                row()
                    .gap_2()
                    .child(
                        win_action(
                            "confirm-clean",
                            crate::i18n::tr("确认清理"),
                            Look::Danger,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    if let Some(preview) = ws.files.clean.take() {
                                        ws.file_request(FileRequest::Clean { preview });
                                    }
                                });
                            },
                        )
                        .small(),
                    )
                    .child(
                        win_action(
                            "cancel-clean",
                            crate::i18n::tr("取消"),
                            Look::Ghost,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| ws.files.clean = None);
                            },
                        )
                        .small(),
                    ),
            );
        } else {
            clean_card = clean_card
                .child(secondary(crate::i18n::tr(
                    "降低总容量上限或需要回收旧留存文件时，可先预览待清理清单再确认执行。",
                )))
                .child(
                    row().child(
                        win_action(
                            "preview-clean",
                            crate::i18n::tr("预览可清理文件"),
                            Look::Outline,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.files.clean =
                                        ws.files.activity.as_ref().map(|a| a.cleanup.clone());
                                });
                            },
                        )
                        .small(),
                    ),
                );
        }

        column()
            .gap_3()
            .child(kpi_row)
            .child(tasks_card)
            .children(owner.then_some(clean_card))
    }

    fn render_file_draft_bar(&self, ws: &Workspace, cx: &Context<Self>) -> Div {
        let Some(draft) = ws.files.edit.as_ref() else {
            return div();
        };
        let input_err = self.active_file_input_error(draft);
        let validation = match input_err {
            Some(err) => Err(err),
            None => draft.validate().map_err(|e| e.to_string()),
        };
        let valid = validation.is_ok();
        let status = match validation {
            Ok(()) => div()
                .text_size(px(12.))
                .text_color(rgb(GREEN))
                .font_weight(FontWeight::MEDIUM)
                .child(crate::i18n::tr("有未保存的文件策略修改 · 校验通过")),
            Err(err) => div()
                .text_size(px(12.))
                .text_color(rgb(RED))
                .font_weight(FontWeight::MEDIUM)
                .child(err),
        };

        row()
            .flex_shrink_0()
            .justify_between()
            .gap_3()
            .px_5()
            .py_3()
            .bg(rgb(PAPER))
            .border_t_1()
            .border_color(rgb(LINE))
            .child(div().flex_1().min_w_0().child(status))
            .child(
                row()
                    .gap_2()
                    .child(win_action(
                        "discard-files",
                        crate::i18n::tr("放弃修改"),
                        Look::Ghost,
                        cx,
                        |this, w, cx| {
                            let live = this.workspace.read(cx).files.policy.clone();
                            this.update_ws(cx, |ws, _| {
                                ws.files.edit = None;
                                ws.files.limit = None;
                            });
                            if let Some(policy) = live.as_ref() {
                                this.sync_file_inputs_to(policy, w, cx);
                            }
                        },
                    ))
                    .child(
                        win_action(
                            "apply-files",
                            crate::i18n::tr("保存并应用"),
                            Look::Primary,
                            cx,
                            |this, _, cx| {
                                let Some(p) = this.workspace.read(cx).files.edit.clone() else {
                                    return;
                                };
                                if this.active_file_input_error(&p).is_some()
                                    || p.validate().is_err()
                                {
                                    return;
                                }
                                this.update_ws(cx, |ws, _| {
                                    ws.apply_files_policy(p);
                                });
                            },
                        )
                        .disabled(!valid),
                    ),
            )
    }

    fn file_switch_row(
        &self,
        id: &'static str,
        key: &'static str,
        title: &'static str,
        desc: &'static str,
        checked: bool,
    ) -> Div {
        let ws = self.workspace.clone();
        row()
            .justify_between()
            .gap_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .child(secondary(desc)),
            )
            .child(
                Switch::new(id)
                    .accessibility_label(title)
                    .checked(checked)
                    .on_click(move |&next, _, cx| {
                        ws.update(cx, |ws, cx| {
                            set_policy_key(ws, key, next.into());
                            cx.notify();
                        });
                    }),
            )
    }

    fn file_limit_row(&self, policy: &Policy, spec: &LimitSpec) -> Div {
        let key = spec.key;
        let val = read_policy_u32(policy, key);
        let label = crate::i18n::tr(spec.label);
        let hint = crate::i18n::tr(spec.hint);
        let unit = display_unit(spec.unit);
        let err = self.file_limit_error(policy, key);
        let conv = err
            .is_none()
            .then(|| conversion_hint(val, spec.unit))
            .flatten();
        let control = if let Some(input) = self.numeric.file_fields.get(key) {
            row()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .children(conv.map(|c| secondary(c).flex_shrink_0()))
                .child(
                    div().w(px(108.)).child(
                        Input::new(input)
                            .aria_label(label)
                            .id(SharedString::from(format!("lim-input-{key}")))
                            .small(),
                    ),
                )
                .child(secondary(unit).w(px(38.)).flex_shrink_0())
        } else {
            row().items_center().flex_shrink_0().child(badge(
                format!("{val} {unit}"),
                BLUE,
                BLUE_BG,
            ))
        };
        column()
            .gap_1()
            .py_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().font_weight(FontWeight::MEDIUM).child(label))
                            .child(secondary(hint)),
                    )
                    .child(control),
            )
            .children(err.map(|msg| {
                div()
                    .text_size(px(12.))
                    .text_color(rgb(RED))
                    .font_weight(FontWeight::MEDIUM)
                    .child(msg)
            }))
    }
}

fn page_heading(title: &'static str, subtitle: &'static str) -> Div {
    column()
        .gap_0p5()
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_size(px(19.))
                .child(title),
        )
        .child(secondary(subtitle))
}

fn stat_tile(label: &'static str, value: String) -> Div {
    column()
        .flex_1()
        .min_w(px(140.))
        .gap_0p5()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(WASH))
        .border_1()
        .border_color(rgb(LINE))
        .child(secondary(label))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(value),
        )
}

fn kpi_card(symbol: IconName, title: &'static str, headline: String, lines: Vec<String>) -> Div {
    card()
        .flex_1()
        .min_w(px(180.))
        .gap_1p5()
        .child(
            row()
                .gap_1p5()
                .child(icon(symbol, BLUE, 14.))
                .child(secondary(title).font_weight(FontWeight::SEMIBOLD)),
        )
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_size(px(15.))
                .truncate()
                .child(headline),
        )
        .children(lines.into_iter().map(|line| secondary(line).truncate()))
}
