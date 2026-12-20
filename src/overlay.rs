use crate::{Msg, Result};
use serde_json::json;
use std::{cell::OnceCell, rc::Rc};
use tao::{
    event_loop::{EventLoop, EventLoopBuilder},
    platform::windows::{EventLoopBuilderExtWindows, WindowExtWindows},
    window::Window,
};
use windows_sys::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};
const RESTORE_ID: i32 = 0x52b0;

pub fn event_loop(mut builder: EventLoopBuilder<Msg>) -> EventLoop<Msg> {
    let sender = Rc::new(OnceCell::<tao::event_loop::EventLoopProxy<Msg>>::new());
    let callback = sender.clone();
    builder.with_msg_hook(move |ptr| {
        // Tao passes a Windows MSG that is valid for the duration of this callback.
        let msg = unsafe { &*ptr.cast::<MSG>() };
        if msg.message == WM_HOTKEY && msg.wParam == RESTORE_ID as usize {
            if let Some(proxy) = callback.get() {
                let _ = proxy.send_event(Msg::Input(json!({"kind":"pass"})));
            }
            return true;
        }
        false
    });
    let events = builder.build();
    let _ = sender.set(events.create_proxy());
    events
}
pub struct Overlay {
    pass: bool,
    level: i32,
}
impl Default for Overlay {
    fn default() -> Self {
        Self {
            pass: false,
            level: 100,
        }
    }
}
impl Overlay {
    pub fn toggle(&mut self, win: &Window) -> Result<bool> {
        let hwnd = win.hwnd() as *mut _;
        // Reserve a way back before disabling the window's hit testing.
        if !self.pass
            && unsafe { RegisterHotKey(hwnd, RESTORE_ID, MOD_CONTROL | MOD_NOREPEAT, b'T' as u32) }
                == 0
        {
            return Err("Ctrl+T 已被占用，无法启用鼠标穿透".into());
        }
        let result = self.apply(win, !self.pass, self.level);
        if self.pass == result.is_ok() {
            unsafe {
                UnregisterHotKey(hwnd, RESTORE_ID);
            }
        }
        result?;
        self.pass = !self.pass;
        Ok(self.pass)
    }
    pub fn opacity(&mut self, win: &Window, target: Option<i32>, increase: bool) -> Result<i32> {
        let level = target
            .unwrap_or(self.level + if increase { 5 } else { -5 })
            .clamp(10, 100);
        self.apply(win, self.pass, level)?;
        self.level = level;
        Ok(level)
    }
    /// Maximizing, restoring and minimizing can make Windows replace the
    /// extended window style (dropping WS_EX_LAYERED and its alpha). Re-apply
    /// the last chosen overlay state after every resize so transparency sticks.
    pub fn restore(&self, win: &Window) -> Result<()> {
        if self.level >= 100 && !self.pass {
            return Ok(());
        }
        self.apply(win, self.pass, self.level)
    }
    fn apply(&self, win: &Window, pass: bool, level: i32) -> Result<()> {
        // Only change the two overlay flags of the caller's live application window.
        unsafe {
            let hwnd = win.hwnd() as *mut _;
            let before = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let mut style = before & !(WS_EX_LAYERED | WS_EX_TRANSPARENT);
            if pass || level < 100 {
                style |= WS_EX_LAYERED;
            }
            if pass {
                style |= WS_EX_TRANSPARENT;
            }
            SetWindowLongW(hwnd, GWL_EXSTYLE, style as i32);
            if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 != style
                || (style & WS_EX_LAYERED != 0
                    && SetLayeredWindowAttributes(hwnd, 0, (level * 255 / 100) as u8, LWA_ALPHA)
                        == 0)
            {
                SetWindowLongW(hwnd, GWL_EXSTYLE, before as i32);
                return Err("调整窗口透明度失败".into());
            }
        }
        Ok(())
    }
}
