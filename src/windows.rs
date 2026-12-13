use crate::{Effect, Point, Rect, Settings};
use std::{
    cell::RefCell,
    ffi::c_void,
    path::PathBuf,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{Dwm::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Input::KeyboardAndMouse::GetAsyncKeyState, WindowsAndMessaging::*},
    },
};

pub fn show_startup_error(error: &eframe::Error) {
    let mut message: Vec<u16> = format!(
        "Spot ON could not open. Please share the details below if you need help.\n\n{error}"
    )
    .encode_utf16()
    .collect();
    message.push(0);
    unsafe {
        MessageBoxW(
            null_mut(),
            message.as_ptr(),
            w!("Spot ON could not start"),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn bounds(rect: RECT) -> Rect {
    Rect::new(
        f64::from(rect.left),
        -f64::from(rect.bottom),
        f64::from(rect.right),
        -f64::from(rect.top),
    )
}

fn point(position: POINT) -> Point {
    Point {
        x: f64::from(position.x),
        y: -f64::from(position.y),
    }
}

pub fn mouse() -> Point {
    let mut position = POINT::default();
    // Winit sets per-monitor DPI awareness, so these coordinates and the window
    // and display bounds all use physical pixels.
    unsafe { GetCursorPos(&mut position) };
    point(position)
}

pub fn key_down(code: u16) -> bool {
    // The shared shortcut settings use the macOS hardware key IDs.
    let virtual_key = match code {
        59 => 0xA2,
        62 => 0xA3, // left/right Control
        58 => 0xA4,
        61 => 0xA5, // left/right Alt
        56 => 0xA0,
        60 => 0xA1, // left/right Shift
        55 => 0x5B,
        54 => 0x5C, // left/right Windows
        49 => 0x20,
        97 => 0x75,
        100 => 0x77, // Space, F6, F8
        53 => 0x1B,  // Escape
        _ => return false,
    };
    unsafe { GetAsyncKeyState(virtual_key) < 0 }
}

pub fn input_permission() -> bool {
    true
}
pub fn request_input_permission() {}

fn settings_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Spot ON")
            .join("settings.ron"),
    )
}

pub fn load_settings() -> Settings {
    settings_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|data| ron::from_str(&data).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &Settings) {
    let (Some(path), Ok(text)) = (settings_path(), ron::to_string(settings)) else {
        return;
    };
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_ok() {
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&temporary, text).is_ok() {
            let _ = std::fs::rename(&temporary, &path);
        }
        let _ = std::fs::remove_file(temporary);
    }
}

thread_local! {
    static CLICKS: RefCell<Vec<Point>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn observe_mouse(code: i32, event: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0
        && matches!(
            event as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        )
    {
        let event = &*(data as *const MSLLHOOKSTRUCT);
        CLICKS.with_borrow_mut(|clicks| clicks.push(point(event.pt)));
    }
    // The hook only observes clicks. The application below still receives them.
    CallNextHookEx(null_mut(), code, event, data)
}

pub struct ClickMonitor {
    hook: HHOOK,
    buttons: [bool; 5],
}

impl ClickMonitor {
    pub fn new() -> Self {
        let hook = unsafe {
            SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(observe_mouse),
                GetModuleHandleW(null()),
                0,
            )
        };
        Self {
            hook,
            buttons: mouse_buttons(),
        }
    }

    pub fn outside_press(&mut self, hole: Rect, cursor: Point) -> bool {
        let exact =
            CLICKS.with_borrow_mut(|clicks| clicks.drain(..).any(|click| !hole.contains(click)));
        let buttons = mouse_buttons();
        let pressed = buttons
            .iter()
            .zip(self.buttons)
            .any(|(down, was_down)| *down && !was_down);
        self.buttons = buttons;
        exact || (self.hook.is_null() && pressed && !hole.contains(cursor))
    }

    pub fn discard(&mut self) {
        CLICKS.with_borrow_mut(Vec::clear);
        self.buttons = mouse_buttons();
    }
}

impl Drop for ClickMonitor {
    fn drop(&mut self) {
        if !self.hook.is_null() {
            unsafe { UnhookWindowsHookEx(self.hook) };
        }
        CLICKS.with_borrow_mut(Vec::clear);
    }
}

fn mouse_buttons() -> [bool; 5] {
    [1, 2, 4, 5, 6].map(|key| unsafe { GetAsyncKeyState(key) < 0 })
}

#[derive(Clone)]
pub struct WindowInfo {
    pub id: u32,
    pub label: String,
    pub bounds: Rect,
}

pub fn windows(_: Option<u32>) -> Vec<WindowInfo> {
    let mut windows = Vec::new();
    unsafe {
        EnumWindows(
            Some(list_window),
            &mut windows as *mut Vec<WindowInfo> as LPARAM,
        )
    };
    windows
}

unsafe extern "system" fn list_window(window: HWND, output: LPARAM) -> i32 {
    let mut pid = 0;
    GetWindowThreadProcessId(window, &mut pid);
    if pid == std::process::id()
        || IsWindowVisible(window) == 0
        || IsIconic(window) != 0
        || GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
    {
        return 1;
    }
    let mut cloaked = 0_u32;
    DwmGetWindowAttribute(
        window,
        DWMWA_CLOAKED as u32,
        (&mut cloaked as *mut u32).cast(),
        4,
    );
    if cloaked != 0 {
        return 1;
    }
    let mut title = [0_u16; 512];
    let length = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
    if length == 0 {
        return 1;
    }
    let mut rect = RECT::default();
    let status = DwmGetWindowAttribute(
        window,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        (&mut rect as *mut RECT).cast(),
        std::mem::size_of::<RECT>() as u32,
    );
    if status < 0 && GetWindowRect(window, &mut rect) == 0 {
        return 1;
    }
    let rect = bounds(rect);
    if rect.width() >= 64.0 && rect.height() >= 48.0 {
        (&mut *(output as *mut Vec<WindowInfo>)).push(WindowInfo {
            // USER object handles carry their identifying value in the low 32 bits.
            id: window as usize as u32,
            label: String::from_utf16_lossy(&title[..length as usize]),
            bounds: rect,
        });
    }
    1
}

fn screens() -> Vec<Rect> {
    let mut screens = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(list_screen),
            &mut screens as *mut Vec<Rect> as LPARAM,
        )
    };
    screens
}

unsafe extern "system" fn list_screen(_: HMONITOR, _: HDC, rect: *mut RECT, output: LPARAM) -> i32 {
    (&mut *(output as *mut Vec<Rect>)).push(bounds(*rect));
    1
}

struct Overlay {
    window: HWND,
    geometry: Option<(Rect, Option<Rect>)>,
    effect: Option<(Effect, u8)>,
    visible: bool,
    next_blur: Instant,
}

impl Overlay {
    fn new() -> Option<Self> {
        let window = unsafe {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(overlay_proc),
                hInstance: instance,
                lpszClassName: w!("SpotOn.Overlay"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                class.lpszClassName,
                w!("Spot ON"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                instance,
                null::<c_void>(),
            );
            if window.is_null() {
                return None;
            }
            // Supported on Windows 10 2004 and later. The regular desktop blit
            // also omits layered windows unless CAPTUREBLT is explicitly requested.
            SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
            window
        };
        Some(Self {
            window,
            geometry: None,
            effect: None,
            visible: false,
            next_blur: Instant::now(),
        })
    }

    fn show(&mut self, screen: Rect, hole: Option<Rect>, effect: Effect, strength: u8) {
        let geometry_changed = self.geometry != Some((screen, hole));
        let effect_changed = self.effect != Some((effect, strength));
        let now = Instant::now();
        unsafe {
            if self.geometry.map(|geometry| geometry.0) != Some(screen) {
                SetWindowPos(
                    self.window,
                    HWND_TOPMOST,
                    screen.left as i32,
                    -screen.top as i32,
                    screen.width() as i32,
                    screen.height() as i32,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
            if geometry_changed {
                set_region(self.window, screen, hole);
                self.geometry = Some((screen, hole));
            }
            if effect_changed {
                SetWindowLongPtrW(
                    self.window,
                    GWLP_USERDATA,
                    isize::from(effect == Effect::Blur),
                );
                SetLayeredWindowAttributes(
                    self.window,
                    0,
                    (u16::from(strength) * 255 / 100) as u8,
                    LWA_ALPHA,
                );
                self.effect = Some((effect, strength));
            }
            if !self.visible {
                ShowWindow(self.window, SW_SHOWNOACTIVATE);
                self.visible = true;
            }
            if geometry_changed || effect_changed || effect == Effect::Blur && now >= self.next_blur
            {
                InvalidateRect(self.window, null(), 0);
                self.next_blur = now + Duration::from_millis(80);
            }
        }
    }

    fn hide(&mut self) {
        if self.visible {
            unsafe { ShowWindow(self.window, SW_HIDE) };
            self.visible = false;
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.window) };
    }
}

unsafe fn set_region(window: HWND, screen: Rect, hole: Option<Rect>) {
    let Some(hole) = hole else {
        SetWindowRgn(window, null_mut(), 1);
        return;
    };
    let exterior = CreateRectRgn(0, 0, screen.width() as i32, screen.height() as i32);
    if exterior.is_null() {
        return;
    }
    let cutout = CreateRectRgn(
        (hole.left - screen.left).round() as i32,
        (screen.top - hole.top).round() as i32,
        (hole.right - screen.left).round() as i32,
        (screen.top - hole.bottom).round() as i32,
    );
    if cutout.is_null() {
        DeleteObject(exterior);
        return;
    }
    let result = CombineRgn(exterior, exterior, cutout, RGN_DIFF);
    DeleteObject(cutout);
    // A successful SetWindowRgn transfers ownership of the region to Windows.
    if result == 0 || SetWindowRgn(window, exterior, 1) == 0 {
        DeleteObject(exterior);
    }
}

unsafe extern "system" fn overlay_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut paint);
            if !dc.is_null() {
                let blur = GetWindowLongPtrW(window, GWLP_USERDATA) != 0;
                if !blur || !paint_blur(window, dc) {
                    FillRect(dc, &paint.rcPaint, GetStockObject(BLACK_BRUSH));
                }
            }
            EndPaint(window, &paint);
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

unsafe fn paint_blur(window: HWND, target: HDC) -> bool {
    let mut region = RECT::default();
    if GetWindowRect(window, &mut region) == 0 {
        return false;
    }
    let width = region.right - region.left;
    let height = region.bottom - region.top;
    // Downsample, then interpolate back up for a live soft-focus image.
    let small_width = (width / 14).max(1);
    let small_height = (height / 14).max(1);
    let desktop = GetDC(null_mut());
    if desktop.is_null() {
        return false;
    }
    let buffer = CreateCompatibleDC(desktop);
    let bitmap = CreateCompatibleBitmap(desktop, small_width, small_height);
    let mut drawn = false;
    if !buffer.is_null() && !bitmap.is_null() {
        let previous = SelectObject(buffer, bitmap);
        if !previous.is_null() {
            SetStretchBltMode(buffer, HALFTONE);
            SetBrushOrgEx(buffer, 0, 0, null_mut());
            if StretchBlt(
                buffer,
                0,
                0,
                small_width,
                small_height,
                desktop,
                region.left,
                region.top,
                width,
                height,
                SRCCOPY,
            ) != 0
            {
                SetStretchBltMode(target, HALFTONE);
                SetBrushOrgEx(target, 0, 0, null_mut());
                drawn = StretchBlt(
                    target,
                    0,
                    0,
                    width,
                    height,
                    buffer,
                    0,
                    0,
                    small_width,
                    small_height,
                    SRCCOPY,
                ) != 0;
            }
            SelectObject(buffer, previous);
        }
    }
    if !bitmap.is_null() {
        DeleteObject(bitmap);
    }
    if !buffer.is_null() {
        DeleteDC(buffer);
    }
    ReleaseDC(null_mut(), desktop);
    drawn
}

#[derive(Default)]
pub struct Desktop {
    monitors: Vec<Rect>,
    overlays: Vec<Option<Overlay>>,
    last_scan: Option<Instant>,
}

impl Desktop {
    pub fn apply(&mut self, hole: Option<Rect>, effect: Effect, strength: u8) {
        let Some(hole) = hole.filter(|_| strength > 0) else {
            for overlay in self.overlays.iter_mut().flatten() {
                overlay.hide();
            }
            self.last_scan = None;
            return;
        };
        let now = Instant::now();
        if self
            .last_scan
            .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(400))
        {
            self.monitors = screens();
            self.overlays.resize_with(self.monitors.len(), Overlay::new);
            self.last_scan = Some(now);
        }
        for (&screen, overlay) in self.monitors.iter().zip(&mut self.overlays) {
            if let Some(overlay) = overlay {
                let cutout = screen.intersection(hole);
                if cutout == Some(screen) {
                    overlay.hide();
                } else {
                    overlay.show(screen, cutout, effect, strength);
                }
            }
        }
    }
}
