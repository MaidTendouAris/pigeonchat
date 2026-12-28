//! Native system tray integration (Windows) with clean no-op fallbacks for
//! headless tests and non-Windows platforms.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayEvent {
    Show,
    Quit,
}

#[cfg(windows)]
mod platform {
    use super::TrayEvent;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::{
        ffi::OsStr,
        os::windows::ffi::OsStrExt,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread::{self, JoinHandle},
    };
    use windows::{
        Win32::{
            Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Shell::{
                    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                    NOTIFYICONDATAW, Shell_NotifyIconW,
                },
                WindowsAndMessaging::{
                    AppendMenuW, CREATESTRUCTW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
                    DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos,
                    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HICON, IDI_APPLICATION,
                    IMAGE_ICON, IsIconic, LR_SHARED, LoadIconW, LoadImageW, MF_SEPARATOR,
                    MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
                    RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW,
                    SetForegroundWindow, SetMenuDefaultItem, SetWindowLongPtrW, ShowWindow,
                    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
                    WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
                    WM_NCCREATE, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
                },
            },
        },
        core::{PCWSTR, w},
    };

    const WM_TRAY: u32 = WM_APP + 1;
    const TRAY_ICON_ID: u32 = 1;
    const CMD_SHOW: u32 = 1001;
    const CMD_QUIT: u32 = 1002;

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn hwnd_of(window: &gpui_kit::Window) -> Option<HWND> {
        let raw = HasWindowHandle::window_handle(window).ok()?.as_raw();
        let RawWindowHandle::Win32(handle) = raw else {
            return None;
        };
        Some(HWND(handle.hwnd.get() as *mut _))
    }

    pub(crate) fn hide_window(window: &gpui_kit::Window) -> bool {
        let Some(hwnd) = hwnd_of(window) else {
            return false;
        };
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        true
    }

    pub(crate) fn show_window(window: &gpui_kit::Window) -> bool {
        let Some(hwnd) = hwnd_of(window) else {
            return false;
        };
        unsafe {
            let cmd = if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(hwnd, cmd);
            let _ = SetForegroundWindow(hwnd);
        }
        true
    }

    struct TrayState {
        tx: mpsc::Sender<TrayEvent>,
        english: Arc<AtomicBool>,
        icon: HICON,
        taskbar_created: u32,
    }

    fn load_tray_icon(hinstance: HINSTANCE) -> HICON {
        unsafe {
            let cx = GetSystemMetrics(SM_CXSMICON).max(16);
            let cy = GetSystemMetrics(SM_CYSMICON).max(16);
            if let Ok(handle) = LoadImageW(
                Some(hinstance),
                PCWSTR(std::ptr::without_provenance(1)),
                IMAGE_ICON,
                cx,
                cy,
                LR_SHARED,
            ) && !handle.is_invalid()
            {
                return HICON(handle.0);
            }
            LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
        }
    }

    fn make_nid(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        let tip = wide("PigeonChat");
        let n = tip.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        nid
    }

    unsafe fn add_icon(hwnd: HWND, icon: HICON) -> bool {
        let nid = make_nid(hwnd, icon);
        unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() }
    }

    unsafe fn remove_icon(hwnd: HWND) {
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
    }

    unsafe fn show_context_menu(hwnd: HWND, state: &TrayState) {
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let english = state.english.load(Ordering::Relaxed);
        let show_label = wide(if english {
            "Show PigeonChat"
        } else {
            "显示主窗口"
        });
        let quit_label = wide(if english { "Quit" } else { "退出" });
        unsafe {
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_SHOW as usize,
                PCWSTR(show_label.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_QUIT as usize,
                PCWSTR(quit_label.as_ptr()),
            );
            let _ = SetMenuDefaultItem(menu, CMD_SHOW, 0);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
                pt.x,
                pt.y,
                Some(0),
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            match cmd.0 as u32 {
                CMD_SHOW => {
                    let _ = state.tx.send(TrayEvent::Show);
                }
                CMD_QUIT => {
                    let _ = state.tx.send(TrayEvent::Quit);
                }
                _ => {}
            }
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const CREATESTRUCTW;
            if !cs.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
                }
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TrayState;
        if ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        let state = unsafe { &*ptr };
        match msg {
            WM_TRAY => {
                let event = (lparam.0 as u32) & 0xffff;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        let _ = state.tx.send(TrayEvent::Show);
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => unsafe {
                        show_context_menu(hwnd, state);
                    },
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                unsafe {
                    remove_icon(hwnd);
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe {
                    remove_icon(hwnd);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            m if state.taskbar_created != 0 && m == state.taskbar_created => {
                unsafe {
                    add_icon(hwnd, state.icon);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    #[derive(Default)]
    pub(crate) struct Tray {
        rx: Option<mpsc::Receiver<TrayEvent>>,
        english: Arc<AtomicBool>,
        hwnd: Option<isize>,
        thread: Option<JoinHandle<()>>,
    }

    impl Tray {
        pub(crate) fn new(window: &gpui_kit::Window, english: bool) -> Self {
            let flag = Arc::new(AtomicBool::new(english));
            // Do not create a real OS tray icon during headless test windows.
            if hwnd_of(window).is_none() {
                return Self {
                    rx: None,
                    english: flag,
                    hwnd: None,
                    thread: None,
                };
            }
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Option<isize>>(1);
            let english_for_thread = Arc::clone(&flag);
            let thread = thread::Builder::new()
                .name("pigeon-tray".into())
                .spawn(move || unsafe {
                    let Ok(module) = GetModuleHandleW(None) else {
                        let _ = ready_tx.send(None);
                        return;
                    };
                    let hinstance: HINSTANCE = module.into();
                    let class_name = w!("PigeonChatTrayWindow");
                    let wc = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        lpfnWndProc: Some(tray_wnd_proc),
                        hInstance: hinstance,
                        lpszClassName: class_name,
                        ..Default::default()
                    };
                    let _ = RegisterClassExW(&wc);
                    let icon = load_tray_icon(hinstance);
                    let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
                    let state = Box::new(TrayState {
                        tx,
                        english: english_for_thread,
                        icon,
                        taskbar_created,
                    });
                    let state_ptr = Box::into_raw(state);
                    let Ok(hwnd) = CreateWindowExW(
                        WS_EX_TOOLWINDOW,
                        class_name,
                        w!("PigeonChat Tray"),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        Some(hinstance),
                        Some(state_ptr.cast()),
                    ) else {
                        drop(Box::from_raw(state_ptr));
                        let _ = ready_tx.send(None);
                        return;
                    };
                    if !add_icon(hwnd, icon) {
                        let _ = ready_tx.send(None);
                        let _ = DestroyWindow(hwnd);
                        return;
                    }
                    let _ = ready_tx.send(Some(hwnd.0 as isize));
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                })
                .ok();
            let hwnd = ready_rx.recv().ok().flatten();
            Self {
                rx: hwnd.map(|_| rx),
                english: flag,
                hwnd,
                thread,
            }
        }

        pub(crate) fn ready(&self) -> bool {
            self.hwnd.is_some()
        }
        pub(crate) fn remind(&self) -> bool {
            let Some(handle) = self.hwnd else {
                return false;
            };
            let mut nid = make_nid(HWND(handle as *mut _), HICON::default());
            nid.uFlags = NIF_INFO;
            let title = wide("PigeonChat");
            let message = wide(crate::i18n::tr(
                "已最小化到托盘。点击托盘图标恢复窗口，右键选择「退出」关闭应用。",
            ));
            nid.szInfoTitle[..title.len()].copy_from_slice(&title);
            let n = message.len().min(255);
            nid.szInfo[..n].copy_from_slice(&message[..n]);
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() }
        }
        pub(crate) fn poll(&self) -> Option<TrayEvent> {
            self.rx.as_ref()?.try_recv().ok()
        }

        pub(crate) fn set_english(&self, english: bool) {
            self.english.store(english, Ordering::Relaxed);
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            if let Some(raw) = self.hwnd.take() {
                unsafe {
                    let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::TrayEvent;

    #[derive(Default)]
    pub(crate) struct Tray;

    impl Tray {
        pub(crate) fn new(_window: &gpui_kit::Window, _english: bool) -> Self {
            Self
        }

        pub(crate) fn poll(&self) -> Option<TrayEvent> {
            None
        }

        pub(crate) fn set_english(&self, _english: bool) {}
    }

    pub(crate) fn hide_window(_window: &gpui_kit::Window) -> bool {
        false
    }

    pub(crate) fn show_window(_window: &gpui_kit::Window) -> bool {
        false
    }
}

pub(crate) use platform::{Tray, hide_window, show_window};
