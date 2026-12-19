//! Direct (non-capturing) embedding of another application's window.
//!
//! The chosen top-level window is temporarily reparented as a child of the
//! RefBoard window and placed above the WebView2 surface at the card's screen
//! rectangle. Its original parent, styles, placement and visibility are saved
//! and restored when the card is removed, the scene changes, or RefBoard exits.
//! Windows that reject reparenting fall back to the WGC capture path.
use crate::{Msg, Result};
use std::{
    collections::HashMap,
    mem::size_of,
    ptr::null_mut,
    sync::{Mutex, OnceLock},
    thread,
    time::Duration,
};
use tao::event_loop::EventLoopProxy;
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn},
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_UNAWARE, SetThreadDpiAwarenessContext},
    UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, GetParent, GetWindowLongW, GetWindowPlacement,
        GetWindowThreadProcessId, HWND_TOP, IsIconic, IsWindow, IsWindowVisible, SW_HIDE, SW_SHOW,
        SWP_FRAMECHANGED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW, SetParent, SetWindowLongW, SetWindowPlacement, SetWindowPos, ShowWindow,
        WINDOWPLACEMENT, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_APPWINDOW,
        WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
    },
};

struct State {
    id: u64,
    hwnd: usize,
    owner: usize,
    original_parent: usize,
    style: i32,
    exstyle: i32,
    placement: WINDOWPLACEMENT,
    visible: bool,
    z: i64,
}

fn registry() -> &'static Mutex<HashMap<u64, State>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u64, State>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hwnd(value: usize) -> HWND {
    value as HWND
}

unsafe fn restore(state: &State) {
    unsafe {
        let hwnd = hwnd(state.hwnd);
        if IsWindow(hwnd) == 0 {
            return;
        }
        // A clipping region applied while embedded must never follow the
        // window back to its original top-level life.
        SetWindowRgn(hwnd, null_mut(), 1);
        ShowWindow(hwnd, SW_HIDE);
        SetParent(hwnd, state.original_parent as HWND);
        SetWindowLongW(hwnd, GWL_STYLE, state.style);
        SetWindowLongW(hwnd, GWL_EXSTYLE, state.exstyle);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        SetWindowPlacement(hwnd, &state.placement);
        ShowWindow(hwnd, SW_SHOW);
        SetWindowPlacement(hwnd, &state.placement);
    }
}

fn remove_state(id: u64) -> Option<State> {
    registry().lock().unwrap().remove(&id)
}

fn watch(id: u64, hwnd_value: usize, owner: usize, proxy: EventLoopProxy<Msg>) {
    loop {
        thread::sleep(Duration::from_millis(280));
        let present = registry()
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|state| state.hwnd == hwnd_value && state.owner == owner);
        if !present {
            return;
        }
        if unsafe { IsWindow(hwnd(hwnd_value)) } == 0 {
            remove_state(id);
            let _ = proxy.send_event(Msg::EmbedClosed {
                id,
                reason: "窗口已关闭".into(),
            });
            return;
        }
        if unsafe { GetParent(hwnd(hwnd_value)) } != owner as HWND {
            unsafe {
                SetWindowRgn(hwnd(hwnd_value), null_mut(), 1);
            }
            remove_state(id);
            let _ = proxy.send_event(Msg::EmbedClosed {
                id,
                reason: "窗口已脱离嵌入".into(),
            });
            return;
        }
    }
}

/// Reparent `window` under `owner` (the RefBoard main window). On failure the
/// target window is left untouched and the caller falls back to capture.
pub fn attach(id: u64, window: u64, owner: usize, proxy: EventLoopProxy<Msg>) -> Result<()> {
    if id == 0 || window == 0 {
        return Err("窗口不可用".into());
    }
    let window = window as usize;
    if unsafe { IsWindow(hwnd(window)) } == 0 {
        return Err("窗口已关闭".into());
    }
    if unsafe { IsWindowVisible(hwnd(window)) } == 0 {
        return Err("窗口不可见".into());
    }
    if unsafe { IsIconic(hwnd(window)) } != 0 {
        return Err("窗口已最小化".into());
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd(window), &mut pid);
    }
    if pid == std::process::id() {
        return Err("不能嵌入 RefBoard 自身".into());
    }
    {
        let map = registry().lock().unwrap();
        if map.values().any(|state| state.hwnd == window) {
            return Err("该窗口已被直接嵌入".into());
        }
    }
    if let Some(old) = remove_state(id) {
        unsafe { restore(&old) };
    }
    let mut placement: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    placement.length = size_of::<WINDOWPLACEMENT>() as u32;
    if unsafe { GetWindowPlacement(hwnd(window), &mut placement) } == 0 {
        return Err("无法读取窗口位置".into());
    }
    let original_parent = unsafe { GetParent(hwnd(window)) } as usize;
    let style = unsafe { GetWindowLongW(hwnd(window), GWL_STYLE) };
    let exstyle = unsafe { GetWindowLongW(hwnd(window), GWL_EXSTYLE) };
    let state = State {
        id,
        hwnd: window,
        owner,
        original_parent,
        style,
        exstyle,
        placement,
        visible: false,
        z: 0,
    };

    // The target must already carry WS_CHILD before SetParent when the owner
    // window belongs to a Tao/wry process; otherwise Windows returns a stale
    // parent state and GetParent stays null. Keep the old style for restore.
    let remove_style =
        (WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU)
            as i32;
    let add_style = (WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN) as i32;
    let child_style = (style & !remove_style) | add_style;
    let child_exstyle = exstyle & !(WS_EX_APPWINDOW as i32);
    unsafe {
        // Without WS_CLIPCHILDREN the Tao host can repaint over a GDI child
        // window (e.g. WinForms), leaving it visually blank even though it is
        // above WebView2 in z-order. This flag is harmless for Edge/Chromium.
        let owner_style = GetWindowLongW(hwnd(owner), GWL_STYLE);
        if owner_style & (WS_CLIPCHILDREN as i32) == 0 {
            SetWindowLongW(hwnd(owner), GWL_STYLE, owner_style | WS_CLIPCHILDREN as i32);
            SetWindowPos(
                hwnd(owner),
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        SetWindowLongW(hwnd(window), GWL_STYLE, child_style);
        SetWindowLongW(hwnd(window), GWL_EXSTYLE, child_exstyle);
    }
    // Windows rejects reparenting across different DPI awareness modes. The
    // target may be DPI-unaware while RefBoard is per-monitor aware, so switch
    // only this calling thread's context for the SetParent call and restore it
    // immediately afterwards.
    let previous_context = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
    let previous = unsafe { SetParent(hwnd(window), hwnd(owner)) };
    let observed = unsafe { GetParent(hwnd(window)) } as usize;
    if !previous_context.is_null() {
        unsafe {
            SetThreadDpiAwarenessContext(previous_context);
        }
    }
    if observed != owner {
        // Some windows (or a higher-integrity process) refuse reparenting.
        unsafe {
            SetParent(hwnd(window), original_parent as HWND);
            SetWindowLongW(hwnd(window), GWL_STYLE, style);
            SetWindowLongW(hwnd(window), GWL_EXSTYLE, exstyle);
        }
        let _ = previous;
        return Err("该窗口不允许直接嵌入".into());
    }
    unsafe {
        ShowWindow(hwnd(window), SW_HIDE);
        SetWindowPos(
            hwnd(window),
            HWND_TOP,
            0,
            0,
            8,
            8,
            SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_HIDEWINDOW,
        );
    }
    registry().lock().unwrap().insert(id, state);
    thread::Builder::new()
        .name(format!("direct-watch-{id}"))
        .spawn(move || watch(id, window, owner, proxy))
        .ok();
    Ok(())
}

/// A native child window otherwise always paints above the WebView surface.
/// Cut holes for DOM layers that are ranked above this card (selected cards,
/// frame members, embed title bars, annotation frame titles) so the normal
/// RefBoard stacking order is visible even where a native window overlaps it.
fn apply_region(
    target: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    occluders: &[(i32, i32, i32, i32)],
) {
    let mut cuts = Vec::new();
    for &(left, top, right, bottom) in occluders {
        let left = left.max(x);
        let top = top.max(y);
        let right = right.min(x + width);
        let bottom = bottom.min(y + height);
        if right > left && bottom > top {
            cuts.push((left - x, top - y, right - x, bottom - y));
        }
    }
    unsafe {
        if cuts.is_empty() {
            SetWindowRgn(target, null_mut(), 1);
            return;
        }
        let region = CreateRectRgn(0, 0, width, height);
        if region.is_null() {
            return;
        }
        for (left, top, right, bottom) in cuts {
            let cut = CreateRectRgn(left, top, right, bottom);
            if !cut.is_null() {
                CombineRgn(region, region, cut, RGN_DIFF);
                DeleteObject(cut as _);
            }
        }
        // On success the system owns the region and frees it with the window.
        if SetWindowRgn(target, region, 1) == 0 {
            DeleteObject(region as _);
        }
    }
}

/// Keep native windows ordered by their card's effective stacking rank so a
/// newly selected direct-embedded card also comes in front of the other
/// directly embedded windows.
fn order_windows(map: &HashMap<u64, State>) {
    let mut order: Vec<(i64, u64, HWND)> = map
        .values()
        .filter(|state| state.visible)
        .map(|state| (state.z, state.id, hwnd(state.hwnd)))
        .collect();
    order.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    for (_, _, target) in order {
        unsafe {
            SetWindowPos(
                target,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Position the embedded native window in the RefBoard client area. The
/// coordinates are physical pixels relative to the RefBoard client origin.
/// When `visible` is false the window is temporarily hidden (menus, dialogs,
/// off-screen cards), while remaining a child. `occluders` are physical-pixel
/// rectangles of higher-ranked DOM layers to cut out of the native window's
/// region; `z` is the card's effective DOM stacking rank.
pub fn set_rect(
    id: u64,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    visible: bool,
    z: i64,
    occluders: &[(i32, i32, i32, i32)],
) {
    let mut map = registry().lock().unwrap();
    let Some(state) = map.get_mut(&id) else {
        return;
    };
    let target = hwnd(state.hwnd);
    if unsafe { IsWindow(target) } == 0 {
        return;
    }
    state.z = z;
    if visible {
        let width = width.max(1);
        let height = height.max(1);
        unsafe {
            // GDI apps (e.g. WinForms) may stay unpainted after being shown
            // only through SetWindowPos; an explicit ShowWindow lets their
            // normal WM_SHOWWINDOW / WM_PAINT initialization run.
            ShowWindow(target, SW_SHOW);
            SetWindowPos(
                target,
                HWND_TOP,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        apply_region(target, x, y, width, height, occluders);
        state.visible = true;
        order_windows(&map);
    } else if state.visible {
        unsafe {
            ShowWindow(target, SW_HIDE);
        }
        state.visible = false;
    }
}

pub fn detach(id: u64) {
    if let Some(state) = remove_state(id) {
        unsafe { restore(&state) };
        // Give the target window a moment to repaint as a top-level window
        // before another attach could touch it again.
    }
}

pub fn detach_all() {
    let states: Vec<State> = {
        let mut map = registry().lock().unwrap();
        map.drain().map(|(_, state)| state).collect()
    };
    for state in states {
        unsafe { restore(&state) };
    }
}
