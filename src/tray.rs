use crate::{Action, log, native::wide};
use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const ICON: u32 = WM_APP + 1;
const CLICK: u32 = WM_APP + 2;
const RECREATE: u32 = WM_APP + 3;
static TASKBAR_CREATED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
pub struct Tray {
    window: HWND,
    created: u32,
    icons: [HICON; 2],
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            // A shell can deliver these synchronously, bypassing PeekMessage.
            // Queue them for the same stateful handler used for posted events.
            ICON if matches!(lp as u32, WM_LBUTTONUP | WM_RBUTTONUP) => {
                PostMessageW(hwnd, CLICK, wp, lp);
                0
            }
            m if m != 0 && TASKBAR_CREATED.get() == Some(&m) => {
                PostMessageW(hwnd, RECREATE, 0, 0);
                0
            }
            WM_CLOSE | WM_ENDSESSION if msg == WM_CLOSE || wp != 0 => {
                PostQuitMessage(0);
                0
            }
            WM_POWERBROADCAST | WM_TIMECHANGE => {
                PostMessageW(hwnd, WM_NULL, 0, 0);
                1
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

impl Tray {
    pub fn new(paused: bool) -> io::Result<Self> {
        unsafe {
            let class = WNDCLASSW {
                hInstance: GetModuleHandleW(null()),
                lpfnWndProc: Some(wnd_proc),
                lpszClassName: w!("WinRust.BingRotation"),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(io::Error::last_os_error());
            }
            // A hidden top-level window receives TaskbarCreated after WinRust restarts.
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.lpszClassName,
                w!("必应精选壁纸"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                class.hInstance,
                null(),
            );
            if window.is_null() {
                return Err(io::Error::last_os_error());
            }
            let images: [&[u8]; 2] = [include_bytes!("active.png"), include_bytes!("paused.png")];
            let icons = images.map(|png| {
                CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x30000, 32, 32, 0)
            });
            let created =
                *TASKBAR_CREATED.get_or_init(|| RegisterWindowMessageW(w!("TaskbarCreated")));
            let tray = Self {
                window,
                icons,
                created,
            };
            if icons.iter().any(|i| i.is_null()) {
                return Err(io::Error::other("cannot decode tray icon"));
            }
            tray.show(paused);
            let id = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: window,
                uID: 1,
                ..Default::default()
            };
            let mut bounds = RECT::default();
            if Shell_NotifyIconGetRect(&id, &mut bounds) == 0 {
                log("tray ready");
            }
            Ok(tray)
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            ..Default::default()
        }
    }

    pub fn show(&self, paused: bool) {
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        data.uCallbackMessage = ICON;
        data.hIcon = self.icons[paused as usize];
        let state = if paused { "已暂停" } else { "轮播中" };
        let tip = wide(&format!("必应精选壁纸 · {state}\n左键换图，右键菜单"));
        data.szTip[..tip.len()].copy_from_slice(&tip);
        unsafe {
            if Shell_NotifyIconW(NIM_MODIFY, &data) == 0 && Shell_NotifyIconW(NIM_ADD, &data) == 0 {
                log("tray waiting for taskbar");
            }
        }
    }

    fn menu(&self, paused: bool) -> Option<Action> {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            AppendMenuW(menu, MF_STRING, 1, w!("下一张"));
            AppendMenuW(
                menu,
                MF_STRING,
                2,
                if paused {
                    w!("恢复轮播")
                } else {
                    w!("暂停轮播")
                },
            );
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            SetForegroundWindow(self.window);
            let selected = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.window,
                null(),
            );
            PostMessageW(self.window, WM_NULL, 0, 0);
            DestroyMenu(menu);
            match selected {
                1 => Some(Action::Next),
                2 => Some(if paused {
                    Action::Resume
                } else {
                    Action::Pause
                }),
                _ => None,
            }
        }
    }

    pub fn pump(&self, paused: bool) -> Option<Action> {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                match msg.message {
                    WM_QUIT => return Some(Action::Stop),
                    ICON | CLICK if msg.lParam as u32 == WM_LBUTTONUP => return Some(Action::Next),
                    ICON | CLICK if msg.lParam as u32 == WM_RBUTTONUP => return self.menu(paused),
                    m if m == RECREATE || (m != 0 && m == self.created) => self.show(paused),
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        None
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.data());
            for icon in self.icons {
                DestroyIcon(icon);
            }
            DestroyWindow(self.window);
        }
    }
}
