//! Release discovery runs on Tokio, independently of any chat server or voice session.
mod github;
mod install;
#[cfg(test)]
mod tests;
mod ui;

use crate::{
    settings::SettingsPage,
    workspace::{Panel, Workspace},
};
use gpui_kit::{Context, Window};
#[cfg(windows)]
pub(crate) use install::wait_for_parent;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tempfile::{NamedTempFile, TempPath};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: i64 = 24 * 60 * 60;
const RETRY: i64 = 60 * 60;

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Problem {
    Network,
    Limited,
    Unavailable,
    Invalid,
    Changed,
    Integrity,
    Disk,
    Launch,
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Package {
    size: u64,
    sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Release {
    tag: String,
    package: Option<Package>,
}

impl Release {
    fn is_newer(&self) -> bool {
        github::version(&self.tag).is_some_and(|remote| {
            let local = semver::Version::parse(VERSION).expect("Cargo package version");
            remote.cmp_precedence(&local).is_gt()
        })
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct History {
    disabled: bool,
    attempted: Option<i64>,
    checked: Option<i64>,
    error: Option<Problem>,
    latest: Option<Release>,
    dismissed: Option<i64>,
}

impl History {
    fn due(&self, at: i64) -> bool {
        let interval = if self.error.is_some() { RETRY } else { DAY };
        !self.disabled
            && self
                .attempted
                .is_none_or(|last| at < last || at.saturating_sub(last) >= interval)
    }

    fn record(&mut self, result: Result<Release, Problem>, manual: bool, at: i64) {
        self.attempted = Some(at);
        match result {
            Ok(release) => {
                if manual || self.latest.as_ref() != Some(&release) {
                    self.dismissed = None;
                }
                self.latest = Some(release);
                self.checked = Some(at);
                self.error = None;
            }
            Err(problem) => self.error = Some(problem),
        }
    }

    fn available(&self) -> Option<&Release> {
        self.latest.as_ref().filter(|r| r.is_newer())
    }

    fn banner(&self, at: i64) -> Option<&Release> {
        if self
            .dismissed
            .is_some_and(|then| at >= then && at.saturating_sub(then) < DAY)
        {
            return None;
        }
        self.available()
    }
}

#[derive(Default)]
enum Work {
    #[default]
    Idle,
    Checking,
    Downloading {
        bytes: Arc<AtomicU64>,
        cancel: tokio::task::AbortHandle,
    },
    Installing,
}

pub(crate) struct Updates {
    path: PathBuf,
    history: History,
    save_failed: bool,
    work: Work,
    ready: Option<TempPath>,
    problem: Option<Problem>,
}

impl Updates {
    pub(crate) fn new(path: PathBuf) -> Self {
        let history = path
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= 8192)
            .and_then(|_| std::fs::read(&path).ok())
            .and_then(|data| serde_json::from_slice::<History>(&data).ok())
            .filter(|h| {
                h.latest
                    .as_ref()
                    .is_none_or(|r| github::version(&r.tag).is_some())
            })
            .unwrap_or_default();
        Self {
            path,
            history,
            save_failed: false,
            work: Work::Idle,
            ready: None,
            problem: None,
        }
    }

    fn save(&mut self) {
        let write = || -> std::io::Result<()> {
            let mut file = NamedTempFile::new_in(self.path.parent().unwrap())?;
            serde_json::to_writer(&mut file, &self.history)?;
            file.persist(&self.path)?;
            Ok(())
        };
        self.save_failed = write().is_err();
    }

    fn checked(&mut self, result: Result<Release, Problem>, manual: bool) {
        if let Ok(release) = &result
            && self.history.latest.as_ref() != Some(release)
        {
            self.ready = None;
        }
        self.history.record(result, manual, now());
        self.work = Work::Idle;
        self.save();
    }

    pub(crate) fn installing(&self) -> bool {
        matches!(self.work, Work::Installing)
    }

    fn idle(&self) -> bool {
        matches!(self.work, Work::Idle)
    }
}

impl Workspace {
    pub(crate) fn start_update_checks(cx: &Context<Self>) {
        let executor = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            loop {
                if weak
                    .update(cx, |this, cx| this.check_updates(false, cx))
                    .is_err()
                {
                    break;
                }
                // Re-read wall time after sleep/resume instead of counting UI ticks.
                executor.timer(Duration::from_secs(60)).await;
            }
        })
        .detach();
    }

    fn check_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        if !self.updates.idle() || (!manual && !self.updates.history.due(now())) {
            return;
        }
        self.updates.work = Work::Checking;
        if manual {
            self.updates.problem = None;
        }
        cx.notify();
        let job = self.runtime.spawn(github::latest());
        cx.spawn(async move |weak, cx| {
            let result = job.await.unwrap_or(Err(Problem::Network));
            let _ = weak.update(cx, |this, cx| {
                this.updates.checked(result, manual);
                cx.notify();
            });
        })
        .detach();
    }

    fn download_update(&mut self, cx: &mut Context<Self>) {
        let Some(release) = self.updates.history.available().cloned() else {
            return;
        };
        if !self.updates.idle()
            || self.updates.ready.is_some()
            || release.package.is_none()
            || !install::SUPPORTED
        {
            return;
        }
        let bytes = Arc::new(AtomicU64::new(0));
        let progress = bytes.clone();
        let job = self.runtime.spawn(async move {
            let path = install::executable()?;
            github::download(&release, path.parent().ok_or(Problem::Disk)?, &progress).await
        });
        self.updates.work = Work::Downloading {
            bytes,
            cancel: job.abort_handle(),
        };
        self.updates.problem = None;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            while !job.is_finished() {
                executor.timer(Duration::from_millis(250)).await;
                if weak
                    .update(cx, |this, cx| {
                        if this.panel == Panel::Settings
                            && this.settings_page == SettingsPage::Updates
                        {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    job.abort();
                    return;
                }
            }
            let result = job.await;
            let _ = weak.update(cx, |this, cx| {
                this.updates.work = Work::Idle;
                match result {
                    Ok(Ok(path)) => {
                        this.updates.ready = Some(path);
                        this.updates.history.dismissed = None;
                    }
                    Ok(Err(error)) => this.updates.problem = Some(error),
                    Err(error) if error.is_cancelled() => {}
                    Err(_) => this.updates.problem = Some(Problem::Disk),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn restart_blocked(&self) -> bool {
        self.backup_busy || self.files.busy > 0 || !self.files.tickets.is_empty()
    }

    fn install_update(&mut self, _w: &mut Window, cx: &mut Context<Self>) {
        if self.restart_blocked() || !self.updates.idle() {
            return;
        }
        let Some(package) = self.updates.history.available().and_then(|r| r.package) else {
            return;
        };
        let Some(staged) = self.updates.ready.take() else {
            return;
        };
        self.updates.work = Work::Installing;
        let job = self
            .runtime
            .spawn_blocking(move || install::restart(staged, package));
        cx.spawn(async move |weak, cx| {
            let result = job.await.unwrap_or(Err(Problem::Disk));
            let _ = weak.update(cx, |this, cx| match result {
                Ok(()) => cx.quit(),
                Err(error) => {
                    this.updates.work = Work::Idle;
                    this.updates.problem = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
