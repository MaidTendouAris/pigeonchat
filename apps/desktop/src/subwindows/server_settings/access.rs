use super::*;
use crate::i18n::tr;
use pigeon_protocol::{MAX_INVITE_MINUTES, MAX_INVITES, TextTransport};
use std::{io::Write, path::Path};

fn transport_name(t: TextTransport) -> &'static str {
    match t {
        TextTransport::Quic => "QUIC",
        TextTransport::Wss => "WSS",
    }
}

fn write_codes(path: &Path, codes: &[String], expires: i64) -> anyhow::Result<()> {
    let utc = chrono::DateTime::from_timestamp(expires, 0)
        .ok_or_else(|| anyhow::anyhow!("Invalid date"))?
        .to_rfc3339();
    let mut output = String::from("invite_code,expires_at_utc\r\n");
    for code in codes {
        anyhow::ensure!(
            code.len() == 16 && code.bytes().all(|b| b.is_ascii_alphanumeric()),
            "Invalid invitation"
        );
        output.push_str(&format!("{code},{utc}\r\n"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(output.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

impl SubWindow {
    fn export_invites(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((codes, expires)) = self.workspace.read(cx).invite_batch.clone() else {
            return;
        };
        let name = format!(
            "PigeonChat-invites-{}.csv",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        );
        let dest =
            cx.prompt_for_new_path(&std::env::current_dir().unwrap_or_default(), Some(&name));
        cx.spawn_in(window, async move |weak, cx| {
            let result: anyhow::Result<_> = async {
                let Some(mut path) = dest.await?? else {
                    return Ok(None);
                };
                if path.extension().is_none() {
                    path.set_extension("csv");
                }
                write_codes(&path, &codes, expires)?;
                Ok(Some(path))
            }
            .await;
            let _ = weak.update_in(cx, |this, _, cx| {
                this.numeric.invite_notice = match result {
                    Ok(Some(path)) => {
                        Some(localized!("已导出到 {}", "Saved to {}", path.display()))
                    }
                    Err(e) => Some(localized!(
                        "导出失败，请选择新文件。{e}",
                        "Export failed. Select a new file. {e}"
                    )),
                    Ok(None) => None,
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_server_access(
        &self,
        ws: &Workspace,
        owner: bool,
        cx: &Context<Self>,
    ) -> Div {
        let Some(state) = ws.snapshot.as_ref() else {
            return column();
        };
        let policy = state.access;
        let voice = policy.voice_enabled;
        let only = policy.invite_only;
        let active = state.active_transport;
        let mut page = column().gap_4().child(page_heading(
            tr("传输与邀请"),
            tr("传输方式重启后切换，语音和加入限制即时生效。"),
        ));
        let mut transport = card().gap_3().child(
            row()
                .justify_between()
                .child(section_title(IconName::Network, tr("文字传输")))
                .child(badge(transport_name(active), GREEN, GREEN_BG)),
        );
        if owner {
            let mut choices = row().gap_2();
            for (id, mode) in [
                ("transport-quic", TextTransport::Quic),
                ("transport-wss", TextTransport::Wss),
            ] {
                let selected = policy.text_transport == mode;
                choices = choices.child(
                    win_action(
                        id,
                        transport_name(mode),
                        if selected {
                            Look::Primary
                        } else {
                            Look::Outline
                        },
                        cx,
                        move |this, _, cx| {
                            this.update_ws(cx, |ws, _| {
                                ws.request(
                                    Command::SetTextTransport { transport: mode },
                                    Some(FollowUp::Generic),
                                )
                            })
                        },
                    )
                    .disabled(selected),
                );
            }
            transport=transport.child(choices)
                .child(secondary(tr("QUIC 使用 UDP，适合实时语音。WSS 仅用 TCP，文件直连关闭，语音可能受网络阻塞影响。")))
                .child(secondary(tr("WSS 地址用 wss://域名:端口，省略端口时使用 443。服务端仍使用启动参数指定的端口。")));
            if active != policy.text_transport {
                let next = transport_name(policy.text_transport);
                transport = transport.child(
                    secondary(localized!(
                        "已保存。重启后使用 {next}，请通知成员更换连接地址。",
                        "Saved. Switch to {next} after restart and share the new address."
                    ))
                    .text_color(rgb(BLUE)),
                );
            }
        }
        let mut voice_row = row()
            .justify_between()
            .gap_2()
            .child(section_title(IconName::UsersRound, tr("语音服务")));
        let mut access_row = row()
            .justify_between()
            .gap_2()
            .child(section_title(IconName::KeyRound, tr("仅限邀请码加入")));
        if owner {
            voice_row = voice_row.child(win_action(
                "voice-service",
                if voice {
                    tr("关闭语音")
                } else {
                    tr("开启语音")
                },
                if voice { Look::Outline } else { Look::Primary },
                cx,
                move |this, _, cx| {
                    this.update_ws(cx, |ws, _| {
                        ws.request(
                            Command::SetVoiceEnabled { enabled: !voice },
                            Some(FollowUp::Generic),
                        )
                    })
                },
            ));
            access_row = access_row.child(win_action(
                "invite-only",
                if only {
                    tr("允许自由加入")
                } else {
                    tr("开启邀请限制")
                },
                if only { Look::Outline } else { Look::Primary },
                cx,
                move |this, _, cx| {
                    this.update_ws(cx, |ws, _| {
                        ws.request(
                            Command::SetInviteOnly { enabled: !only },
                            Some(FollowUp::Generic),
                        )
                    })
                },
            ));
        } else {
            voice_row = voice_row.child(secondary(if voice {
                tr("已启用")
            } else {
                tr("未启用")
            }));
            access_row = access_row.child(secondary(if only {
                tr("已启用")
            } else {
                tr("未启用")
            }));
        }
        page = page
            .child(transport)
            .child(card().gap_2().child(voice_row).child(secondary(tr(
                "关闭会让所有成员退出语音频道，空置的临时频道会按原规则清理。文字聊天保持连接。",
            ))))
            .child(card().gap_2().child(access_row).child(secondary(tr(
                "只对首次加入的新身份生效。原有成员可直接回访，服务器密码仍需单独验证。",
            ))));
        if ws.me().is_none_or(|me| me.role < Role::Admin) {
            return page;
        }
        let Some((count, minutes)) = &self.numeric.invite_fields else {
            return page;
        };
        let (n_input, m_input) = (count.clone(), minutes.clone());
        let mut invites = card()
            .gap_3()
            .child(section_title(IconName::KeyRound, tr("一次性邀请码")))
            .child(secondary(tr(
                "每个码含 16 位大小写字母和数字。请在断开连接前复制或导出，服务端无法找回原码。",
            )))
            .child(
                row()
                    .gap_3()
                    .child(div().flex_1().child(field_view(
                        tr("生成数量（1–500）"),
                        Input::new(count).id("invite-count"),
                    )))
                    .child(div().flex_1().child(field_view(
                        tr("有效分钟数（最长 365 天）"),
                        Input::new(minutes).id("invite-minutes"),
                    ))),
            );
        if let Some((codes, expires)) = &ws.invite_batch {
            let codes_text = codes.join("\n");
            let expiry = chrono::DateTime::from_timestamp(*expires, 0)
                .map(|d| {
                    d.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            invites = invites
                .child(secondary(localized!(
                    "共 {} 个 · 本地时间 {expiry} 到期",
                    "{} invites · Expires {expiry} local time",
                    codes.len()
                )))
                .child(
                    div()
                        .font_family("Consolas")
                        .text_color(rgb(INK))
                        .child(codes.iter().take(4).cloned().collect::<Vec<_>>().join("\n")),
                )
                .children(
                    (codes.len() > 4).then(|| secondary(tr("仅预览前 4 个，复制和导出包含整批。"))),
                )
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(win_action(
                            "invite-copy",
                            tr("复制全部"),
                            Look::Outline,
                            cx,
                            move |this, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    codes_text.clone(),
                                ));
                                this.numeric.invite_notice = Some(tr("邀请码已复制").into());
                            },
                        ))
                        .child(win_action(
                            "invite-export",
                            tr("导出 CSV"),
                            Look::Primary,
                            cx,
                            |this, w, cx| this.export_invites(w, cx),
                        ))
                        .child(win_action(
                            "invite-clear",
                            tr("清空本批显示"),
                            Look::Ghost,
                            cx,
                            |this, _, cx| {
                                this.numeric.invite_notice = None;
                                this.update_ws(cx, |ws, _| ws.invite_batch = None)
                            },
                        )),
                )
                .child(secondary(tr(
                    "清空显示后可生成下一批，已发出的邀请码仍然有效。",
                )));
        } else {
            invites = invites.child(
                row().child(
                    win_action(
                        "invite-create",
                        tr("生成邀请码"),
                        Look::Primary,
                        cx,
                        move |this, _, cx| {
                            let n = n_input
                                .read(cx)
                                .value()
                                .trim()
                                .parse::<u16>()
                                .ok()
                                .filter(|v| (1..=MAX_INVITES).contains(v));
                            let m = m_input
                                .read(cx)
                                .value()
                                .trim()
                                .parse::<u32>()
                                .ok()
                                .filter(|v| (1..=MAX_INVITE_MINUTES).contains(v));
                            let (Some(count), Some(valid_minutes)) = (n, m) else {
                                this.numeric.invite_notice =
                                    Some(tr("数量须为 1–500，有效期须为 1–525600 分钟。").into());
                                return;
                            };
                            this.numeric.invite_notice = None;
                            this.update_ws(cx, |ws, _| {
                                if ws.invite_request.is_none() && ws.invite_batch.is_none() {
                                    ws.invite_request = ws.queue_request(
                                        Command::CreateInvites {
                                            count,
                                            valid_minutes,
                                        },
                                        Some(FollowUp::Generic),
                                    );
                                }
                            })
                        },
                    )
                    .disabled(ws.invite_request.is_some()),
                ),
            );
        }
        if let Some(note) = &self.numeric.invite_notice {
            invites = invites.child(secondary(note.clone()))
        }
        page.child(invites)
    }
}

#[cfg(test)]
mod tests {
    use super::write_codes;
    #[test]
    fn invitation_csv_is_complete_and_does_not_overwrite() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("codes.csv");
        let codes = vec!["AbCdEfGh12345678".into(), "ZXCVbnma12345678".into()];
        write_codes(&path, &codes, 1800000000).unwrap();
        assert!(write_codes(&path, &codes, 1800000000).is_err());
        let data = std::fs::read_to_string(path).unwrap();
        assert_eq!(data.lines().count(), 3);
        for code in codes {
            assert!(data.contains(&code));
        }
    }
}
