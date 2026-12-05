//! Small, non-activating Windows overlay. GDI only paints when Windows invalidates the window.
use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use eframe::egui;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::*,
    },
};
use windows_sys::w;

use crate::game_mode::{Corner, IslandMode, IslandPrefs, Monitor};

const STYLE: u32 = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
const DISPLAY_MS: u32 = 3_000;

#[derive(Default)]
pub struct Island {
    window: Option<Window>,
    focus_hook: Option<FocusHook>,
    shown: Option<Snapshot>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlaybackStatus {
    Paused,
    Buffering,
    Playing,
}

impl PlaybackStatus {
    fn glyph(self) -> char {
        match self {
            Self::Paused => 'Ⅱ',
            Self::Buffering => '…',
            Self::Playing => '▶',
        }
    }
}

struct Snapshot {
    id: String,
    title: String,
    artist: String,
    status: PlaybackStatus,
    volume: u8,
    prefs: IslandPrefs,
}

impl Island {
    pub fn sync(
        &mut self,
        ctx: &egui::Context,
        prefs: IslandPrefs,
        track: Option<(&str, &str, &str)>,
        status: PlaybackStatus,
        volume: u8,
    ) {
        let Some((id, title, artist)) = track.filter(|_| prefs.mode != IslandMode::Off) else {
            *self = Self::default();
            return;
        };
        let follow = prefs.mode == IslandMode::Pinned && prefs.monitor == Monitor::Foreground;
        if self.shown.as_ref().is_some_and(|last|
            last.id == id && last.title == title && last.artist == artist
                && last.status == status && last.volume == volume && last.prefs == prefs
        ) {
            if follow {
                if let Some(window) = self.window.as_mut() {
                    let monitor = select_monitor(prefs.monitor);
                    if window.monitor != monitor {
                        window.place(monitor, prefs.corner);
                    }
                }
            }
            return;
        }
        if follow && self.focus_hook.is_none() {
            self.focus_hook = FocusHook::new(ctx);
        } else if !follow {
            self.focus_hook = None;
        }
        // Cache the attempt too. A failed window creation should not be retried on each audio tick.
        self.shown = Some(Snapshot {
            id: id.into(), title: title.into(), artist: artist.into(), status, volume, prefs,
        });
        if self.window.is_none() {
            self.window = Window::new();
        }
        if let Some(window) = self.window.as_mut() {
            window.show(title, artist, status, volume, prefs);
        }
    }
}

thread_local! {
    static FOCUS_CONTEXT: RefCell<Option<egui::Context>> = const { RefCell::new(None) };
}

struct FocusHook(HWINEVENTHOOK);

impl FocusHook {
    fn new(ctx: &egui::Context) -> Option<Self> {
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(),
                Some(foreground_changed), 0, 0, WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_null() {
            return None;
        }
        FOCUS_CONTEXT.with(|saved| *saved.borrow_mut() = Some(ctx.clone()));
        Some(Self(hook))
    }
}

impl Drop for FocusHook {
    fn drop(&mut self) {
        unsafe { UnhookWinEvent(self.0); }
        FOCUS_CONTEXT.with(|saved| *saved.borrow_mut() = None);
    }
}

unsafe extern "system" fn foreground_changed(
    _: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32,
) {
    // An out-of-context WinEvent hook calls back on its registering UI thread.
    FOCUS_CONTEXT.with(|saved| {
        if let Some(ctx) = saved.borrow().as_ref() {
            ctx.request_repaint();
        }
    });
}

fn select_monitor(preference: Monitor) -> HMONITOR {
    unsafe {
        match preference {
            Monitor::Foreground => MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY),
            Monitor::Primary => MonitorFromPoint(std::mem::zeroed(), MONITOR_DEFAULTTOPRIMARY),
        }
    }
}

struct Window {
    hwnd: HWND,
    monitor: HMONITOR,
    timer: usize,
}

impl Window {
    fn new() -> Option<Self> {
        static CLASS_READY: OnceLock<bool> = OnceLock::new();
        unsafe {
            let name = w!("SiloMusicGameIsland");
            let instance = GetModuleHandleW(null());
            if !*CLASS_READY.get_or_init(|| {
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: name,
                    ..std::mem::zeroed()
                };
                RegisterClassW(&class) != 0
            }) {
                return None;
            }

            // An unowned window stays available when the main window is minimized or in the tray.
            let hwnd = CreateWindowExW(
                STYLE, name, null(), WS_POPUP, 0, 0, 0, 0,
                null_mut(), null_mut(), instance, null(),
            );
            if hwnd.is_null() {
                return None;
            }
            Some(Self { hwnd, monitor: null_mut(), timer: 0 })
        }
    }

    fn place(&mut self, monitor: HMONITOR, corner: Corner) {
        self.monitor = monitor;
        unsafe {
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                ShowWindow(self.hwnd, SW_HIDE);
                return;
            }
            let (mut dpi_x, mut dpi_y) = (96, 96);
            if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) < 0 {
                dpi_x = 96;
            }
            let scale = |px| (px * dpi_x as i32 + 48) / 96;
            let (x, y, width, height) = placement(
                info.rcWork, corner, scale(320), scale(60), scale(20),
            );
            SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    fn show(&mut self, title: &str, artist: &str, status: PlaybackStatus, volume: u8, prefs: IslandPrefs) {
        unsafe {
            let status = status.glyph();
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            let artist = artist.split_whitespace().collect::<Vec<_>>().join(" ");
            let caption: Vec<_> = format!("{status}\n{title}\n{artist}\n{volume}%\n{}", prefs.opacity)
                .encode_utf16().map(|code| if code == 0 { 0xfffd } else { code })
                .chain([0]).collect();
            SetWindowTextW(self.hwnd, caption.as_ptr());
            self.place(select_monitor(prefs.monitor), prefs.corner);
            InvalidateRect(self.hwnd, null(), 0);

            KillTimer(self.hwnd, self.timer);
            self.timer = self.timer.wrapping_add(1).max(1);
            let timer = if prefs.mode == IslandMode::Brief {
                SetTimer(self.hwnd, self.timer, DISPLAY_MS, None)
            } else {
                0
            };
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, timer as isize);
            if prefs.mode == IslandMode::Brief && timer == 0 {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.hwnd); }
    }
}

fn placement(work: RECT, corner: Corner, width: i32, height: i32, margin: i32) -> (i32, i32, i32, i32) {
    let width = width.min((work.right - work.left - margin * 2).max(1));
    let height = height.min((work.bottom - work.top - margin * 2).max(1));
    let x = match corner {
        Corner::TopLeft | Corner::BottomLeft => work.left + margin,
        Corner::TopRight | Corner::BottomRight => work.right - width - margin,
    };
    let y = match corner {
        Corner::TopLeft | Corner::TopRight => work.top + margin,
        Corner::BottomLeft | Corner::BottomRight => work.bottom - height - margin,
    };
    (x, y, width, height)
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_PAINT => paint(hwnd),
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_TIMER => {
            if GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize == wp {
                KillTimer(hwnd, wp);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        _ => DefWindowProcW(hwnd, message, wp, lp),
    }
}

unsafe fn paint(hwnd: HWND) -> LRESULT {
    let mut paint: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(hwnd, &mut paint);
    if !dc.is_null() {
        let mut bounds: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut bounds);
        let width = bounds.right.max(1);
        let height = bounds.bottom.max(1);
        let memory = CreateCompatibleDC(dc);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut pixels = null_mut();
        let bitmap = CreateDIBSection(memory, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        if memory.is_null() || bitmap.is_null() || pixels.is_null() {
            if !bitmap.is_null() { DeleteObject(bitmap); }
            if !memory.is_null() { DeleteDC(memory); }
            EndPaint(hwnd, &paint);
            return 0;
        }
        let old_bitmap = SelectObject(memory, bitmap);
        let background = CreateSolidBrush(0x201c1a);
        FillRect(memory, &bounds, background);
        DeleteObject(background);

        let mut caption = vec![0u16; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
        let len = GetWindowTextW(hwnd, caption.as_mut_ptr(), caption.len() as i32);
        caption.truncate(len.max(0) as usize);
        let mut lines = caption.split(|code| *code == 10);
        let status = lines.next().unwrap_or(&[]);
        let title = lines.next().unwrap_or(&[]);
        let artist = lines.next().unwrap_or(&[]);
        let volume = lines.next().unwrap_or(&[]);
        let opacity = lines.next().and_then(|line| String::from_utf16(line).ok())
            .and_then(|value| value.parse::<u8>().ok()).unwrap_or(100).clamp(45, 100);
        let scale = |px| px * bounds.bottom / 60;
        let text_rect = |left, top, right, bottom| RECT {
            left: scale(left), top: scale(top), right, bottom: scale(bottom),
        };
        let right = bounds.right - scale(14);
        SetBkMode(memory, TRANSPARENT as i32);
        draw_line(memory, status, text_rect(15, 0, scale(40), 60), scale(16), 600, 0x7dccfb, DT_LEFT);
        draw_line(memory, title, text_rect(43, 8, right, 33), scale(16), 600, 0xf6f5f4, DT_LEFT);
        let volume_left = right - scale(42);
        draw_line(memory, artist, text_rect(43, 32, volume_left - scale(6), 52), scale(13), 400, 0xc3b9b1, DT_LEFT);
        let volume_rect = RECT { left: volume_left, ..text_rect(0, 32, right, 52) };
        draw_line(memory, volume, volume_rect, scale(13), 400, 0xc3b9b1, DT_RIGHT);

        // A per-pixel alpha mask softens the rounded edge; a GDI window region cannot.
        let radius = height as f32 * 0.3;
        let data = std::slice::from_raw_parts_mut(pixels as *mut u32, (width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let cx = (x as f32 + 0.5).clamp(radius, width as f32 - radius);
                let cy = (y as f32 + 0.5).clamp(radius, height as f32 - radius);
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let coverage = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                let alpha = (coverage * opacity as f32 * 255.0 / 100.0).round() as u32;
                let color = data[(y * width + x) as usize];
                let b = (color & 0xff) * alpha / 255;
                let g = ((color >> 8) & 0xff) * alpha / 255;
                let r = ((color >> 16) & 0xff) * alpha / 255;
                data[(y * width + x) as usize] = (alpha << 24) | (r << 16) | (g << 8) | b;
            }
        }
        let source = POINT { x: 0, y: 0 };
        let size = SIZE { cx: width, cy: height };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        UpdateLayeredWindow(hwnd, dc, null(), &size, memory, &source, 0, &blend, ULW_ALPHA);
        SelectObject(memory, old_bitmap);
        DeleteObject(bitmap);
        DeleteDC(memory);
    }
    EndPaint(hwnd, &paint);
    0
}

unsafe fn draw_line(dc: HDC, text: &[u16], mut rect: RECT, size: i32, weight: i32, color: u32, alignment: u32) {
    let font = CreateFontW(
        -size.max(1), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32,
        0, 0, CLEARTYPE_QUALITY as u32, 0, w!("Segoe UI"),
    );
    let old = if font.is_null() { null_mut() } else { SelectObject(dc, font) };
    SetTextColor(dc, color);
    DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut rect,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | alignment);
    if !old.is_null() {
        SelectObject(dc, old);
    }
    if !font.is_null() {
        DeleteObject(font);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_overlay_on_a_monitor_left_of_the_primary_display() {
        let monitor = RECT { left: -1920, top: -40, right: 0, bottom: 1000 };
        assert_eq!(placement(monitor, Corner::TopRight, 320, 60, 20), (-340, -20, 320, 60));
        assert_eq!(placement(monitor, Corner::BottomLeft, 320, 60, 20), (-1900, 920, 320, 60));
    }

    #[test]
    fn stale_timeout_cannot_hide_a_new_notification() {
        let window = Window::new().expect("could not create the overlay window");
        unsafe {
            SetWindowLongPtrW(window.hwnd, GWLP_USERDATA, 2);
            SendMessageW(window.hwnd, WM_TIMER, 1, 0);
            assert_eq!(GetWindowLongPtrW(window.hwnd, GWLP_USERDATA), 2);
            SendMessageW(window.hwnd, WM_TIMER, 2, 0);
            assert_eq!(GetWindowLongPtrW(window.hwnd, GWLP_USERDATA), 0);
        }
    }

    #[test]
    fn hit_testing_reaches_a_window_on_another_thread() {
        use std::sync::mpsc::channel;
        use windows_sys::Win32::Foundation::POINT;

        let (ready, target) = channel();
        let desktop = std::thread::spawn(move || unsafe {
            unsafe extern "system" fn target_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                match msg {
                    WM_NCHITTEST => HTCLIENT as LRESULT,
                    WM_DESTROY => { PostQuitMessage(0); 0 }
                    _ => DefWindowProcW(hwnd, msg, wp, lp),
                }
            }

            let class = WNDCLASSW {
                lpfnWndProc: Some(target_proc),
                hInstance: GetModuleHandleW(null()),
                lpszClassName: w!("SiloGameTestTarget"),
                ..std::mem::zeroed()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class.lpszClassName, null(),
                WS_POPUP, 24, 24, 8, 8, null_mut(), null_mut(), class.hInstance, null(),
            );
            assert!(!hwnd.is_null());
            assert_ne!(SetWindowPos(hwnd, HWND_TOPMOST, 24, 24, 8, 8, SWP_NOACTIVATE | SWP_SHOWWINDOW), 0);
            UpdateWindow(hwnd);
            let _ = ready.send(hwnd as usize);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        });

        let lower = target.recv().unwrap() as HWND;
        let point = POINT { x: 27, y: 27 };
        let overlay = Window::new().expect("could not create the overlay window");
        let (baseline, alpha, shown, focused, hit) = unsafe {
            let baseline = WindowFromPoint(point);
            let alpha = SetLayeredWindowAttributes(overlay.hwnd, 0, 200, LWA_ALPHA);
            let shown = SetWindowPos(overlay.hwnd, HWND_TOPMOST, 24, 24, 8, 8, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let result = (baseline, alpha, shown, GetForegroundWindow(), WindowFromPoint(point));
            PostMessageW(lower, WM_CLOSE, 0, 0);
            result
        };
        desktop.join().unwrap();
        assert_eq!(baseline, lower, "test window must receive hit tests");
        assert_ne!(alpha, 0);
        assert_ne!(shown, 0);
        assert_ne!(focused, overlay.hwnd);
        assert_eq!(hit, lower, "the island must pass hit testing to the lower window");
    }

    #[test]
    fn window_is_layered_click_through_and_non_activating() {
        let window = Window::new().expect("could not create the overlay window");
        unsafe {
            let style = GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) as u32;
            assert_eq!(style & (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE),
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE);
            assert_eq!(SendMessageW(window.hwnd, WM_NCHITTEST, 0, 0), HTTRANSPARENT as LRESULT);
            assert_eq!(SendMessageW(window.hwnd, WM_MOUSEACTIVATE, 0, 0), MA_NOACTIVATE as LRESULT);
        }
    }
}
