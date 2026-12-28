use super::*;
use crate::appearance::rgb;
use crate::{
    i18n::tr,
    view::{
        BLUE, BLUE_BG, GREEN, GREEN_BG, Look, RED, action, badge, card, column, icon, local_time,
        row, secondary,
    },
};
use gpui_kit::{
    assets::IconName,
    component::{Disableable, Sizable, switch::Switch},
    *,
};

pub(super) fn problem_text(problem: Problem) -> &'static str {
    match problem {
        Problem::MissingServer => tr("此正式版没有适用于当前服务器的可校验程序。"),
        Problem::Network => tr("无法连接 GitHub，请稍后重试。"),
        Problem::Limited => tr("GitHub 暂时限制了访问，请稍后重试。"),
        Problem::Unavailable => tr("找不到公开正式版，请确认仓库和发布版本已公开。"),
        Problem::Invalid => tr("无法识别 GitHub 正式版信息，请查看发布页。"),
        Problem::Changed => tr("发布内容已变化，请重新检查更新。"),
        Problem::Integrity => tr("安装文件大小或 SHA-256 校验失败，已停止更新。"),
        Problem::Disk => tr("无法写入或替换桌面端，请检查目录权限和空间，或手动更新。"),
        Problem::Launch => tr("新版未能启动，已恢复原文件。"),
        Problem::Restore => {
            tr("未能恢复原文件，请从程序目录的 pigeon-desktop-previous-*.bak 手动恢复。")
        }
    }
}

impl Workspace {
    pub(crate) fn update_banner(&self, cx: &Context<Self>) -> Option<Div> {
        if let Some(banner) = self.server_update_banner(cx) {
            return Some(banner);
        }
        let updates = &self.updates;
        if updates.history.disabled
            || (self.panel == Panel::Settings && self.settings_page == SettingsPage::Updates)
        {
            return None;
        }
        let tag = &updates.history.banner(now())?.tag;
        let text = if updates.ready.is_some() {
            localized!(
                "PigeonChat {tag} 已下载，可选择安装并重启",
                "PigeonChat {tag} is ready to install"
            )
        } else {
            localized!(
                "发现新版本 PigeonChat {tag}",
                "PigeonChat {tag} is available"
            )
        };
        Some(
            row()
                .flex_shrink_0()
                .gap_2()
                .px_4()
                .py_1()
                .bg(rgb(BLUE_BG))
                .child(icon(IconName::Download, BLUE, 16.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(text),
                )
                .child(
                    action(
                        "update-show",
                        tr("查看更新"),
                        Look::Primary,
                        cx,
                        |ws, _, _| {
                            ws.open_settings(SettingsPage::Updates);
                        },
                    )
                    .small(),
                )
                .child(
                    action(
                        "update-later",
                        tr("明天再提醒"),
                        Look::Ghost,
                        cx,
                        |ws, _, _| {
                            ws.updates.history.dismissed = Some(now());
                            ws.updates.save();
                        },
                    )
                    .small(),
                ),
        )
    }

    pub(crate) fn update_settings(&self, cx: &Context<Self>) -> Div {
        let updates = &self.updates;
        let history = &updates.history;
        let available = history.available();
        let checking = matches!(updates.work, Work::Checking);
        let mut status = card()
            .gap_3()
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("PigeonChat {VERSION}")),
                    )
                    .child(badge(
                        localized!("协议 v{}", "Protocol v{}", pigeon_protocol::VERSION),
                        BLUE,
                        BLUE_BG,
                    )),
            )
            .children(history.checked.map(|at| {
                secondary(localized!(
                    "上次成功检查 · {}",
                    "Last successful check · {}",
                    local_time(at)
                ))
            }))
            .children(
                history
                    .error
                    .filter(|_| !checking)
                    .map(|error| secondary(problem_text(error)).text_color(rgb(RED))),
            )
            .children(
                updates
                    .problem
                    .map(|error| secondary(problem_text(error)).text_color(rgb(RED))),
            )
            .children(updates.save_failed.then(|| {
                secondary(tr("无法保存更新偏好，下次启动时可能重新检查。")).text_color(rgb(RED))
            }));
        if let Some(release) = available {
            let tag = &release.tag;
            status = status.child(row().child(badge(
                localized!("可用版本 · {tag}", "Available · {tag}"),
                GREEN,
                GREEN_BG,
            )));
            if let Some(package) = release.package.filter(|_| updates.target.is_some()) {
                status = status.child(self.update_controls(package, cx));
            } else {
                status = status.child(secondary(tr("没有适用于本机平台和当前协议的可校验更新包。请查看发布说明并与服主确认兼容性。")));
            }
        } else if !checking && history.error.is_none() && history.latest.is_some() {
            status = status.child(secondary(tr("当前已是最新版本。")).text_color(rgb(GREEN)));
        }
        status = status.child(
            row()
                .gap_2()
                .flex_wrap()
                .child(
                    action(
                        "update-check",
                        if checking {
                            tr("正在检查…")
                        } else {
                            tr("检查更新")
                        },
                        Look::Outline,
                        cx,
                        |ws, _, cx| ws.check_updates(true, cx),
                    )
                    .disabled(!updates.idle()),
                )
                .child(action(
                    "update-release",
                    tr("GitHub 发布页"),
                    Look::Ghost,
                    cx,
                    |ws, _, cx| {
                        cx.open_url(&releases::release_page(ws.updates.history.available()));
                    },
                )),
        );
        let label = tr("每 24 小时自动检查");
        column().gap_3().child(status).child(
            card()
                .gap_2()
                .child(
                    row()
                        .gap_3()
                        .justify_between()
                        .child(div().min_w_0().child(label))
                        .child(
                            Switch::new("update-auto")
                                .accessibility_label(label)
                                .checked(!history.disabled)
                                .on_change(cx.listener(|ws, enabled: &bool, _, cx| {
                                    ws.updates.history.disabled = !*enabled;
                                    ws.updates.save();
                                    if *enabled {
                                        ws.check_updates(false, cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(secondary(tr(
                    "仅检查正式版。下载和重启都由你确认，不会替换服务端或修改社区数据。",
                ))),
        )
    }

    fn update_controls(&self, package: Package, cx: &Context<Self>) -> Div {
        let updates = &self.updates;
        let total = crate::files::size(package.size);
        let controls = column().gap_2();
        if let Work::Downloading { bytes, .. } = &updates.work {
            let done = bytes.load(Ordering::Relaxed);
            return controls.child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(secondary(localized!(
                        "正在下载 · {} / {total}",
                        "Downloading · {} / {total}",
                        crate::files::size(done)
                    )))
                    .child(
                        action(
                            "update-cancel",
                            tr("取消"),
                            Look::Ghost,
                            cx,
                            |ws, _, _| {
                                if let Work::Downloading { cancel, .. } = &ws.updates.work {
                                    cancel.abort();
                                }
                            },
                        )
                        .small(),
                    ),
            );
        }
        if updates.installing() {
            return controls.child(secondary(tr("正在安装并重启…")));
        }
        if updates.ready.is_some() {
            let blocked = self.restart_blocked();
            return controls
                .child(secondary(tr(
                    "已通过 SHA-256 校验。请先保存草稿；服务端与客户端前两位版本一致即可连接。",
                )))
                .children(updates.server.is_some().then(|| {
                    secondary(tr("请先断开服务器连接，再安装更新。")).text_color(rgb(RED))
                }))
                .children((blocked && updates.server.is_none()).then(|| {
                    secondary(tr("请等待文件传输和身份备份操作结束。")).text_color(rgb(RED))
                }))
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            action(
                                "update-restart",
                                tr("安装并重启"),
                                Look::Primary,
                                cx,
                                |ws, w, cx| {
                                    ws.install_update(w, cx);
                                },
                            )
                            .disabled(!updates.idle() || blocked),
                        )
                        .child(
                            action(
                                "update-discard",
                                tr("放弃本次下载"),
                                Look::Ghost,
                                cx,
                                |ws, _, _| {
                                    ws.updates.ready = None;
                                },
                            )
                            .disabled(!updates.idle()),
                        ),
                );
        }
        controls
            .child(secondary(tr(
                "仅末位版本号变更时无需升级服务端；前两位版本号变更时请与服主同步升级。",
            )))
            .child(
                row().child(
                    action(
                        "update-download",
                        localized!("下载更新 · {total}", "Download · {total}"),
                        Look::Primary,
                        cx,
                        |ws, _, cx| ws.download_update(cx),
                    )
                    .disabled(!updates.idle()),
                ),
            )
    }
}
