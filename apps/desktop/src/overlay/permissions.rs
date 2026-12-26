//! User-initiated, one-session elevation. No scheduled tasks, services,
//! driver installs, or persistent changes to group memberships.
use crate::workspace::Workspace;
use gpui_kit::{
    Context, Window,
    component::{WindowExt as _, dialog::DialogEntrance},
    px,
};
use windows::{
    Win32::UI::{
        Shell::{IsUserAnAdmin, ShellExecuteW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
    core::{HSTRING, w},
};

pub(crate) fn elevated() -> bool {
    unsafe { IsUserAnAdmin().as_bool() }
}

fn request() -> anyhow::Result<()> {
    let path = std::env::current_exe()?;
    let exe = HSTRING::from(path.as_os_str());
    let arguments = HSTRING::from(format!(
        "--wait-for-update-parent {} --overlay-settings",
        std::process::id()
    ));
    // SAFETY: use only the absolute path of this running binary. No file
    // selected in game detection, profile text, or incoming arguments enter
    // the elevation request. UAC handles authorization and cancellation.
    let result = unsafe { ShellExecuteW(None, w!("runas"), &exe, &arguments, None, SW_SHOWNORMAL) };
    anyhow::ensure!(result.0 as isize > 32, "UAC");
    Ok(())
}

impl Workspace {
    pub(crate) fn confirm_overlay_restart(&self, window: &mut Window, cx: &mut Context<Self>) {
        if elevated() {
            return;
        }
        let weak = cx.weak_entity();
        let animate = self.profile.preferences.page_animations;
        let explanation = crate::i18n::tr(
            "Windows 将请求授权。允许后会断开当前通话，整个桌面客户端将以管理员权限运行至退出。管理员权限可用于帧率跟踪和部分传感器，不能保证所有硬件都有读数。取消将继续普通运行。",
        );
        window.open_alert_dialog(cx, move |alert, _, _| {
            let weak = weak.clone();
            alert
                .confirm()
                .centered()
                .width(px(460.))
                .entrance(if animate {
                    DialogEntrance::FadeSlide
                } else {
                    DialogEntrance::None
                })
                .title(crate::i18n::tr("以管理员身份重启 PigeonChat？"))
                .description(explanation)
                .cancel_text(crate::i18n::tr("取消"))
                .ok_text(crate::i18n::tr("请求授权并重启"))
                .on_ok(move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if this.restart_blocked() || this.updates.installing() {
                            this.inform(crate::i18n::tr("请在传输、备份或更新完成后重试。").into());
                            return;
                        }
                        this.capture_main_window_bounds(window);
                        if !this.persist() {
                            return;
                        }
                        match request() {
                            Ok(()) => this.quit_from_tray(window, cx),
                            Err(_) => this.inform(
                                crate::i18n::tr("未获授权或无法重启，已继续普通运行。").into(),
                            ),
                        }
                    });
                    true
                })
        });
    }
}
