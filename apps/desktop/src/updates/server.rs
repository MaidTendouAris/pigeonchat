//! Owner checks belong to one authenticated session. Dropping the receiver
//! makes a late response harmless after a disconnect, server switch or demotion.
use super::{Problem, Release, Updates, ui::problem_text};
use crate::appearance::rgb;
use crate::{
    i18n::tr,
    view::{BLUE, BLUE_BG, Look, action, icon, row},
    workspace::Workspace,
};
use gpui_kit::{Context, Div, ParentElement, Styled, assets::IconName, component::Sizable, div};
use pigeon_protocol::{Role, ServerBuild, ServerTarget};
use tokio::sync::oneshot;

type Result = std::result::Result<Release, Problem>;

pub(super) struct Session {
    build: ServerBuild,
    check: Option<Check>,
    dismissed: bool,
}

enum Check {
    Pending(oneshot::Receiver<Result>),
    Done(Result),
}

// Patch releases only update clients. This release policy is independent of the wire protocol.
fn client_only_patch(current: &str, tag: &str) -> bool {
    use pigeon_protocol::parse_stable_release;
    parse_stable_release(current)
        .zip(parse_stable_release(tag.strip_prefix('v').unwrap_or(tag)))
        .is_some_and(|((major, minor, _), (next_major, next_minor, _))| {
            (major, minor) == (next_major, next_minor)
        })
}

impl Updates {
    pub(crate) fn server_login(&mut self, build: ServerBuild) {
        self.server = Some(Session {
            build,
            check: None,
            dismissed: false,
        });
    }

    pub(crate) fn server_logout(&mut self) {
        self.server = None;
    }

    pub(crate) fn server_version(&self) -> Option<String> {
        let build = &self.server.as_ref()?.build;
        Some(localized!(
            "服务端 {} · 协议 v{}",
            "Server {} · Protocol v{}",
            if build.release.is_empty() {
                tr("未知")
            } else {
                &build.release
            },
            build.protocol
        ))
    }

    fn observe_owner(
        &mut self,
        owner: bool,
        manual: bool,
        start: impl FnOnce(ServerTarget, oneshot::Sender<Result>),
    ) {
        let Some(session) = &mut self.server else {
            return;
        };
        if !owner || session.build.release.is_empty() {
            session.check = None;
            return;
        }
        if matches!(session.check, Some(Check::Pending(_))) || (!manual && session.check.is_some())
        {
            return;
        }
        let (tx, rx) = oneshot::channel();
        session.check = Some(Check::Pending(rx));
        session.dismissed = false;
        start(session.build.target, tx);
    }

    pub(crate) fn checking_server(&self) -> bool {
        self.server
            .as_ref()
            .is_some_and(|s| matches!(s.check, Some(Check::Pending(_))))
    }

    fn available_server(&self) -> Option<&Release> {
        let session = self.server.as_ref()?;
        if let Some(Check::Done(Ok(release))) = &session.check
            && release.is_newer_than(&session.build.release)
            && !client_only_patch(&session.build.release, &release.tag)
        {
            return Some(release);
        }
        None
    }

    pub(crate) fn server_status(&self) -> Option<String> {
        let session = self.server.as_ref()?;
        if session.build.release.is_empty() {
            return Some(tr("服务端未提供应用版本，无法检查更新。").into());
        }
        Some(match session.check.as_ref()? {
            Check::Pending(_) => tr("正在检查…").into(),
            Check::Done(Err(problem)) => problem_text(*problem).into(),
            Check::Done(Ok(_)) => match self.available_server() {
                Some(release) => localized!(
                    "服务端有更新 · {} → {}",
                    "Server update available · {} → {}",
                    session.build.release,
                    release.tag
                ),
                None => tr("服务端已是最新版本。").into(),
            },
        })
    }

    pub(crate) fn server_release_page(&self) -> Option<String> {
        self.available_server()
            .map(|r| pigeon_releases::release_page(Some(r)))
    }
}

impl Workspace {
    pub(crate) fn update_owner_check(&mut self, manual: bool) {
        let owner = self.me().is_some_and(|m| m.role == Role::Owner);
        self.updates.observe_owner(owner, manual, |target, tx| {
            #[cfg(not(test))]
            self.runtime.spawn(async move {
                let _ = tx.send(pigeon_releases::latest_server(target).await);
            });
            #[cfg(test)]
            {
                let _ = target;
                let _ = tx.send(Err(Problem::Unavailable));
            }
        });
    }

    pub(crate) fn poll_server_update(&mut self) -> bool {
        let Some(session) = &mut self.updates.server else {
            return false;
        };
        let Some(Check::Pending(receiver)) = &mut session.check else {
            return false;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(oneshot::error::TryRecvError::Closed) => Err(Problem::Network),
        };
        session.check = Some(Check::Done(result));
        if let Some(release) = self.updates.available_server()
            && let Some(state) = &self.snapshot
            && self.me().is_some_and(|m| m.role == Role::Owner)
        {
            self.center.push(localized!(
                "{} 的服务端可升级到 {}。请查看发布说明中的协议要求。",
                "Server update for {} · {}. Check the release notes for protocol requirements.",
                state.server,
                release.tag
            ));
        }
        true
    }

    pub(super) fn server_update_banner(&self, cx: &Context<Self>) -> Option<Div> {
        if self.me()?.role != Role::Owner || self.updates.server.as_ref()?.dismissed {
            return None;
        }
        let page = self.updates.server_release_page()?;
        Some(
            row()
                .gap_2()
                .flex_shrink_0()
                .px_4()
                .py_1()
                .bg(rgb(BLUE_BG))
                .child(icon(IconName::Download, BLUE, 16.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(self.updates.server_status()?),
                )
                .child(
                    action(
                        "server-update-details",
                        tr("查看发布说明"),
                        Look::Primary,
                        cx,
                        move |_, _, cx| cx.open_url(&page),
                    )
                    .small(),
                )
                .child(
                    action(
                        "server-update-dismiss",
                        tr("知道了"),
                        Look::Ghost,
                        cx,
                        |ws, _, _| {
                            if let Some(session) = &mut ws.updates.server {
                                session.dismissed = true;
                            }
                        },
                    )
                    .small(),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, test::TestWindowExt};

    #[test]
    fn server_reminders_follow_releases_independently_of_protocol() {
        assert!(client_only_patch("0.5.0", "v0.5.1"));
        assert!(!client_only_patch("0.5.0", "v0.6.0"));
        assert!(!client_only_patch("0.5.0", "v1.5.0"));
        assert!(!client_only_patch("0.5.0-rc.1", "v0.5.0"));
    }

    #[gpui_kit::test]
    fn owner_check_is_once_per_session_and_discards_stale_results(cx: &mut TestAppContext) {
        let (model, visual, _temp, _runtime) = crate::ui_tests::client(cx);
        visual.update(|w, cx| {
            model.update(cx, |ws, cx| {
                ws.snapshot.as_mut().unwrap().members[0].role = Role::Owner;
                let updates = &mut ws.updates;
                updates.server_login(ServerBuild::local());
                updates.observe_owner(false, false, |_, _| panic!("non-owner"));
                let mut pending = None;
                updates.observe_owner(true, false, |_, tx| pending = Some(tx));
                updates.observe_owner(true, false, |_, _| panic!("duplicate"));
                updates.server_logout();
                assert!(pending.unwrap().send(Err(Problem::Network)).is_err());
                // The server may be on a different release series from the desktop.
                let older = ServerBuild {
                    release: "0.5.0".into(),
                    ..ServerBuild::local()
                };
                updates.server_login(older.clone());
                updates.observe_owner(true, false, |_, tx| {
                    tx.send(Ok(Release {
                        tag: "v0.5.1".into(),
                        package: None,
                    }))
                    .unwrap();
                });
                assert!(ws.poll_server_update());
                assert!(ws.updates.available_server().is_none());
                ws.updates.server_logout();
                ws.updates.server_login(older);
                let updates = &mut ws.updates;
                updates.observe_owner(true, false, |target, tx| {
                    assert_eq!(target, ServerTarget::local());
                    tx.send(Ok(Release {
                        tag: "v999.0.0".into(),
                        package: None,
                    }))
                    .unwrap();
                });
                assert!(ws.poll_server_update());
                assert!(!ws.poll_server_update());
                ws.updates
                    .observe_owner(true, false, |_, _| panic!("snapshot repeated"));
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.find("server-update-details").visible());
            w.click("server-update-dismiss", cx);
            model.update(cx, |ws, cx| {
                assert!(ws.server_update_banner(cx).is_none());
                assert!(ws.updates.server_status().unwrap().contains("v999.0.0"));
                ws.updates
                    .observe_owner(false, false, |_, _| panic!("demotion"));
                assert!(ws.updates.server_status().is_none());
            });
        });
    }
}
