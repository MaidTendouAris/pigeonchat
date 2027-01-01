use super::*;
use crate::appearance::rgb;
use crate::i18n::tr;
use gpui_kit::component::switch::Switch;
use pigeon_protocol::files::{R2Command, R2Credentials, R2Settings};

pub(super) struct Form {
    scope: String,
    draft: R2Settings,
    endpoint: Entity<InputState>,
    bucket: Entity<InputState>,
    prefix: Entity<InputState>,
    access: Entity<InputState>,
    secret: Entity<InputState>,
    capacity: Entity<InputState>,
    min: Entity<InputState>,
    max: Entity<InputState>,
    ttl: Entity<InputState>,
    confirm: bool,
}

impl Form {
    fn read(&self, cx: &App) -> Result<R2Command, String> {
        let read = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let number = |input| {
            read(input)
                .parse::<u32>()
                .map_err(|_| tr("请输入正整数").to_owned())
        };
        let mut settings = R2Settings {
            endpoint: read(&self.endpoint),
            bucket: read(&self.bucket),
            prefix: read(&self.prefix),
            capacity_mib: read(&self.capacity)
                .parse()
                .map_err(|_| tr("请填写 R2 总容量上限，至少 1 MiB").to_owned())?,
            min_kib: number(&self.min)?,
            max_mib: number(&self.max)?,
            url_seconds: number(&self.ttl)?,
            ..self.draft.clone()
        };
        settings.normalize().map_err(|e| e.to_string())?;
        let access_key = read(&self.access);
        let secret = read(&self.secret);
        let credentials = if access_key.is_empty() && secret.is_empty() {
            None
        } else {
            if access_key.len() != 32 || secret.len() != 64 {
                return Err(tr("请填写 R2 访问密钥 ID 和机密访问密钥").into());
            }
            Some(R2Credentials { access_key, secret })
        };
        Ok(R2Command::Save {
            settings,
            credentials,
        })
    }
}

impl SubWindow {
    pub(super) fn sync_r2(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.workspace.read(cx);
        let Some(status) = ws.files.activity.as_ref().and_then(|a| a.r2.as_ref()) else {
            self.r2 = None;
            return;
        };
        let scope = ws.file_scope();
        if self.r2.as_ref().is_some_and(|form| {
            form.scope == scope && form.draft.revision == status.settings.revision
        }) {
            return;
        }
        let mut draft = status.settings.clone();
        if !status.configured {
            draft.enabled = true;
        }
        let mut input = |placeholder: &str, value: &str, masked| {
            sub_input(window, cx, placeholder, value, masked)
        };
        self.r2 = Some(Form {
            scope,
            endpoint: input(
                "https://<account>.r2.cloudflarestorage.com",
                &draft.endpoint,
                false,
            ),
            bucket: input("Bucket", &draft.bucket, false),
            prefix: input("pigeonchat", &draft.prefix, false),
            access: input("Access Key ID", "", true),
            secret: input("Secret Access Key", "", true),
            capacity: input(
                tr("必填，单位 MiB"),
                &if draft.capacity_mib == 0 {
                    String::new()
                } else {
                    draft.capacity_mib.to_string()
                },
                false,
            ),
            min: input("0", &draft.min_kib.to_string(), false),
            max: input("512", &draft.max_mib.to_string(), false),
            ttl: input("30–900", &draft.url_seconds.to_string(), false),
            draft,
            confirm: false,
        });
    }
    fn r2_cmd(&self, command: R2Command, cx: &mut Context<Self>) {
        let Some(f) = self.r2.as_ref() else { return };
        self.update_ws(cx, |ws, _| {
            if f.scope == ws.file_scope() {
                ws.file_request(FileRequest::R2(Box::new(command)));
            }
        });
    }
    pub(super) fn render_r2(&self, ws: &Workspace, cx: &Context<Self>) -> Div {
        let mut page = column().gap_3();
        let (Some(form), Some(state)) = (
            &self.r2,
            ws.files.activity.as_ref().and_then(|a| a.r2.as_ref()),
        ) else {
            return page.child(card().child(secondary(tr("请刷新监控，或升级服务端以使用 R2。"))));
        };
        let status = if state.checking {
            tr("正在检查连接")
        } else if !state.configured {
            tr("未配置")
        } else if !state.settings.enabled && state.online {
            tr("连接正常，已停用")
        } else if !state.settings.enabled {
            tr("已停用")
        } else if state.online {
            tr("R2 已连接")
        } else {
            tr("当前回退到本地")
        };
        let revision = state.settings.revision;
        let toggle = |id: &'static str,
                      title: &'static str,
                      hint: Option<&'static str>,
                      checked: bool,
                      apply: fn(&mut R2Settings, bool)| {
            let entity = cx.entity().downgrade();
            row()
                .gap_2()
                .justify_between()
                .child(crate::view::optional_help_label(id, tr(title), hint))
                .child(
                    Switch::new(id)
                        .accessibility_label(tr(title))
                        .checked(checked)
                        .on_click(move |&next, _, cx| {
                            let _ = entity.update(cx, |this, cx| {
                                if let Some(form) = &mut this.r2 {
                                    apply(&mut form.draft, next);
                                }
                                cx.notify();
                            });
                        }),
                )
        };
        let mut overview = card()
            .gap_2()
            .child(
                row()
                    .gap_2()
                    .justify_between()
                    .child(section_title(IconName::Folder, "Cloudflare R2"))
                    .child(badge(
                        status,
                        if state.online && state.settings.enabled {
                            GREEN
                        } else {
                            MUTED
                        },
                        CLOUD,
                    )),
            )
            .child(secondary(localized!(
                "云端 {} 个对象 · {}　待清理或其他桶 {} 个",
                "{} objects · {}   Pending or other bucket {}",
                state.stored,
                crate::files::size(state.bytes),
                state.pending
            )))
            .child(secondary(localized!(
                "本次启动已分流 {} 次下载 · {}　回退 {} 次",
                "Offloaded {} downloads · {}   Fallbacks {} since startup",
                state.downloads,
                crate::files::size(state.offloaded),
                state.fallbacks
            )));
        if state.configured {
            overview = overview.child(secondary(match state.last_upload {
                None => tr("当前配置尚未验证实际上传"),
                Some(true) => tr("最近一次 R2 上传已校验"),
                Some(false) => tr("最近一次 R2 上传未通过校验，已回退本地"),
            }));
            let cap = pigeon_protocol::files::mib(state.settings.capacity_mib);
            if state.allocated >= cap {
                overview = overview.child(
                    secondary(tr("已达到 R2 上限，新上传将使用本地留存。")).text_color(rgb(RED)),
                );
            }
            overview = overview.child(secondary(localized!(
                "已占用和预留 {} / {}　剩余 {}",
                "Stored and reserved {} / {}   Remaining {}",
                crate::files::size(state.allocated),
                crate::files::size(cap),
                crate::files::size(cap.saturating_sub(state.allocated))
            )));
        }
        if !state.error.is_empty() {
            overview =
                overview.child(secondary(crate::i18n::system(&state.error)).text_color(rgb(RED)));
        }
        if !ws
            .files
            .policy
            .as_ref()
            .is_some_and(|p| p.enabled && (p.store || p.channel_media.is_some()))
        {
            overview = overview.child(secondary(tr(
                "请先开启文件服务，并允许频道附件或服务器留存。",
            )));
        }
        page = page.child(overview);
        let d = &form.draft;
        let config = card()
            .gap_3()
            .child(toggle(
                "r2-enabled",
                "自动使用 R2",
                Some(tr("连接检查通过后，新留存附件优先使用 R2。连接失败时自动回退，恢复后自动切回。")),
                d.enabled,
                |s, v| s.enabled = v,
            ))
            .child(field_view(
                tr("账户 ID 或 S3 端点"),
                Input::new(&form.endpoint),
            ))
            .child(
                row()
                    .gap_3()
                    .child(
                        field_view(tr("存储桶名称"), Input::new(&form.bucket))
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        field_view(tr("对象前缀"), Input::new(&form.prefix))
                            .flex_1()
                            .min_w_0(),
                    ),
            )
            .child(labeled_field(help_label("r2-capacity", tr("R2 总容量上限 (MiB，必填)"), tr("按本服在该桶已用和预留的容量计数。达到上限后回退本地。单文件上限仍由文件策略控制。")), Input::new(&form.capacity).id("r2-capacity")))
            .child(field_view("Access Key ID", Input::new(&form.access)))
            .child(field_view("Secret Access Key", Input::new(&form.secret)))
            .child(secondary(if state.configured {
                tr("密钥已保存到服务端。两项均留空可沿用当前密钥。")
            } else {
                tr("使用私有桶的对象读写密钥，请勿填写 Cloudflare 令牌。")
            }));
        let mut limits = card()
            .gap_2()
            .child(section_title(IconName::Folder, tr("应用单文件上限")));
        if let Some(p) = ws.files.policy.as_ref() {
            if let Some(m) = p.channel_media {
                limits = limits.child(secondary(localized!(
                    "频道图片 {} MiB · 视频 {} MiB · 通用文件 {} MiB",
                    "Channel images {} MiB · Videos {} MiB · Files {} MiB",
                    m.image_mib,
                    m.video_mib,
                    m.file_mib
                )));
            }
            limits = limits.child(secondary(localized!(
                "高级策略单文件留存上限 {} MiB",
                "Advanced retention limit per file {} MiB",
                p.store_mib
            )));
        }
        limits = limits.child(
            row()
                .gap_2()
                .flex_wrap()
                .child(win_action(
                    "r2-room-limits",
                    tr("调整频道上传限制"),
                    Look::Outline,
                    cx,
                    |this, _, _| this.file_tab = FileTab::Channels,
                ))
                .child(win_action(
                    "r2-store-limits",
                    tr("调整高级留存限制"),
                    Look::Outline,
                    cx,
                    |this, _, _| this.file_tab = FileTab::Storage,
                )),
        );
        page = page.child(limits);
        let scopes = card()
            .gap_3()
            .child(toggle(
                "r2-channels",
                "文字频道留存附件",
                None,
                d.channels,
                |s, v| s.channels = v,
            ))
            .child(toggle(
                "r2-private",
                "私聊留存附件",
                None,
                d.private,
                |s, v| s.private = v,
            ))
            .child(toggle(
                "r2-local",
                "保留本地副本",
                Some(tr(
                    "默认只保存校验文件。R2 不可用时，纯云端附件需等待恢复。此选项仅影响新上传。",
                )),
                d.keep_local,
                |s, v| s.keep_local = v,
            ))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        labeled_field(
                            help_label(
                                "r2-range",
                                tr("R2 分流下限 (KiB)"),
                                tr("分流范围只决定存放位置。范围外的合规文件使用本地留存。"),
                            ),
                            Input::new(&form.min),
                        )
                        .flex_1(),
                    )
                    .child(field_view(tr("R2 分流上限 (MiB)"), Input::new(&form.max)).flex_1())
                    .child(field_view(tr("授权秒数"), Input::new(&form.ttl)).flex_1()),
            )
            .child(secondary(tr(
                "已有文件策略和留存期限继续生效。切换桶或清除凭据会影响原桶的下载和清理。",
            )));
        let mut buttons = row()
            .gap_2()
            .flex_wrap()
            .child(win_action(
                "r2-save",
                tr("保存并应用"),
                Look::Primary,
                cx,
                |this, w, cx| {
                    let Some(f) = &this.r2 else { return };
                    match f.read(cx) {
                        Ok(command) => {
                            set(&f.access, "", w, cx);
                            set(&f.secret, "", w, cx);
                            this.r2_cmd(command, cx);
                        }
                        Err(e) => this.update_ws(cx, |ws, _| ws.form_error(e)),
                    }
                },
            ))
            .child(
                win_action(
                    "r2-check",
                    tr("测试已保存的连接"),
                    Look::Outline,
                    cx,
                    |this, _, cx| this.r2_cmd(R2Command::Check, cx),
                )
                .disabled(!state.configured || state.checking),
            )
            .child(win_action(
                "r2-reset",
                tr("重新载入"),
                Look::Outline,
                cx,
                |this, _, cx| {
                    this.r2 = None;
                    this.update_ws(cx, |ws, _| ws.file_request(FileRequest::Inspect));
                },
            ));
        if state.configured {
            buttons = buttons
                .child(
                    win_action(
                        "r2-disable",
                        tr("立即停用"),
                        Look::Outline,
                        cx,
                        move |this, _, cx| this.r2_cmd(R2Command::Disable { revision }, cx),
                    )
                    .disabled(!state.settings.enabled),
                )
                .child(win_action(
                    "r2-clear",
                    if form.confirm {
                        tr("确认清除凭据")
                    } else {
                        tr("清除凭据")
                    },
                    Look::Danger,
                    cx,
                    move |this, _, cx| {
                        if let Some(f) = &mut this.r2 {
                            if f.confirm {
                                this.r2_cmd(R2Command::Clear { revision }, cx);
                            } else {
                                f.confirm = true;
                            }
                        }
                    },
                ));
        }
        page.child(config).child(scopes).child(buttons)
    }
}
