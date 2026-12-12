//! The harness's own windows, on one UI thread: a target window with two
//! Edit controls (A and B) and a HUD stand-in. Neither is ever activated:
//! both are shown with `SW_SHOWNOACTIVATE`, the HUD is a topmost,
//! click-through `WS_EX_NOACTIVATE` tool window, and nothing here calls
//! `SetForegroundWindow` or sends input. Text reaches the Edit controls only
//! through the engine's pinned-target path (`EM_REPLACESEL` to their handle).

use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};
use std::sync::mpsc;
use std::time::Instant;

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW,
    EndPaint, FillRect, GetDC, GetDIBits, PAINTSTRUCT, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GWL_EXSTYLE, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, IsWindowVisible, LWA_ALPHA, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SMTO_ABORTIFHUNG, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SendMessageTimeoutW, SendMessageW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
    TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_PAINT, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_OVERLAPPED, WS_POPUP,
    WS_VISIBLE, WS_VSCROLL,
};

/// Posted to the HUD: show or hide it to match `HUD_WANTED`.
const WM_SYNC: u32 = WM_APP + 1;
const ES_MULTILINE: u32 = 0x0004;
const ES_AUTOVSCROLL: u32 = 0x0040;

/// 0 hidden, 1 recording, 2 transcribing, 3 error.
static HUD_WANTED: AtomicU8 = AtomicU8::new(0);
static HUD: AtomicIsize = AtomicIsize::new(0);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// What the main thread learns about the windows.
#[derive(Clone)]
pub struct Ui {
    pub target: isize,
    pub edit_a: isize,
    pub edit_b: isize,
    pub hud: isize,
    pub shown: &'static Shown,
}

/// When the HUD last became visible, and whether the foreground window was
/// the same before and after showing it.
pub type Shown = Mutex<Option<(Instant, bool)>>;

static SHOWN: Shown = Mutex::new(None);

impl Ui {
    /// Creates the windows on a new UI thread and returns their handles.
    pub fn start() -> Ui {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("harness-ui".into())
            .spawn(move || {
                // SAFETY: plain Win32 window creation and a message loop on this thread.
                let ui = unsafe { create() };
                let _ = tx.send(ui);
                unsafe { pump() };
            })
            .expect("ui thread");
        rx.recv().expect("ui handles")
    }

    /// Asks the HUD to show (`state` 1 to 3) or hide (0); returns at once.
    pub fn sync_hud(state: u8) {
        HUD_WANTED.store(state, Ordering::Release);
        let hud = HUD.load(Ordering::Acquire);
        if hud != 0 {
            // SAFETY: posting to our own window handle.
            unsafe { PostMessageW(hud as HWND, WM_SYNC, 0, 0) };
        }
    }

    pub fn hud_visible(&self) -> bool {
        // SAFETY: querying our own window.
        unsafe { IsWindowVisible(self.hud as HWND) != 0 }
    }

    /// Whether the HUD carries the styles that keep it from taking focus.
    pub fn hud_never_activates(&self) -> bool {
        // SAFETY: querying our own window.
        let ex = unsafe { GetWindowLongPtrW(self.hud as HWND, GWL_EXSTYLE) } as u32;
        ex & WS_EX_NOACTIVATE != 0 && ex & WS_EX_TRANSPARENT != 0 && ex & WS_EX_TOOLWINDOW != 0
    }

    /// The text of an edit control, ours or the tester's (`WM_GETTEXT`
    /// works across processes, unlike `GetWindowTextW`).
    pub fn text(control: isize) -> String {
        const WM_GETTEXT: u32 = 0x000D;
        const WM_GETTEXTLENGTH: u32 = 0x000E;
        let mut len = 0usize;
        // SAFETY: plain messages with a timeout; the buffer has room for the NUL.
        unsafe {
            SendMessageTimeoutW(control as HWND, WM_GETTEXTLENGTH, 0, 0, SMTO_ABORTIFHUNG, 2000, &mut len);
            let mut buffer = vec![0u16; len + 1];
            let mut got = 0usize;
            SendMessageTimeoutW(
                control as HWND,
                WM_GETTEXT,
                buffer.len(),
                buffer.as_mut_ptr() as isize,
                SMTO_ABORTIFHUNG,
                2000,
                &mut got,
            );
            String::from_utf16_lossy(&buffer[..got.min(len)])
        }
    }

    /// Closes the windows and ends the UI thread.
    pub fn close(&self) {
        // SAFETY: posting to our own windows.
        unsafe {
            PostMessageW(self.hud as HWND, WM_CLOSE, 0, 0);
            PostMessageW(self.target as HWND, WM_CLOSE, 0, 0);
        }
    }
}

/// The current foreground window (never changed by the harness).
pub fn foreground() -> isize {
    // SAFETY: no arguments.
    unsafe { GetForegroundWindow() as isize }
}

unsafe extern "system" fn target_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        // SAFETY: ends this thread's loop once both windows are gone.
        unsafe { PostQuitMessage(0) };
        return 0;
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn hud_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_SYNC => {
            let state = HUD_WANTED.load(Ordering::Acquire);
            // SAFETY: our own window; SW_SHOWNOACTIVATE never activates it.
            unsafe {
                if state == 0 {
                    ShowWindow(hwnd, SW_HIDE);
                } else if IsWindowVisible(hwnd) == 0 {
                    let before = GetForegroundWindow();
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    let at = Instant::now();
                    let same = GetForegroundWindow() == before;
                    *SHOWN.lock().unwrap() = Some((at, same));
                }
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, std::ptr::null(), 1);
            }
            0
        }
        WM_PAINT => {
            // SAFETY: standard paint cycle on our own window.
            unsafe {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut rect: RECT = std::mem::zeroed();
                windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
                let brush = CreateSolidBrush(0x0021_1D1C as COLORREF);
                FillRect(dc, &rect, brush);
                DeleteObject(brush);
                SetBkMode(dc, TRANSPARENT as i32);
                let label = match HUD_WANTED.load(Ordering::Acquire) {
                    1 => "\u{25CF} Recording (injected audio)",
                    2 => "Transcribing...",
                    3 => "Error",
                    _ => "",
                };
                SetTextColor(dc, 0x00B4_C83C as COLORREF);
                let mut text = wide(label);
                DrawTextW(dc, text.as_mut_ptr(), -1, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                EndPaint(hwnd, &ps);
            }
            0
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn create() -> Ui {
    // SAFETY: (whole body) standard window class and window creation.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let target_class = wide("GemVoiceSpikeTarget");
        let hud_class = wide("GemVoiceSpikeHud");
        let edit_class = wide("EDIT");
        let mut class: WNDCLASSW = std::mem::zeroed();
        class.hInstance = instance;
        class.lpfnWndProc = Some(target_proc);
        class.lpszClassName = target_class.as_ptr();
        class.hbrBackground = (16 + 1) as _;
        RegisterClassW(&class);
        class.lpfnWndProc = Some(hud_proc);
        class.lpszClassName = hud_class.as_ptr();
        RegisterClassW(&class);

        let target = CreateWindowExW(
            WS_EX_NOACTIVATE,
            target_class.as_ptr(),
            wide("GemVoice Windows spike target (harness)").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION,
            40,
            40,
            560,
            300,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        let font = CreateFontW(18, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, wide("Segoe UI").as_ptr());
        let edit = |y: i32| {
            let control = CreateWindowExW(
                0,
                edit_class.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | ES_MULTILINE | ES_AUTOVSCROLL,
                10,
                y,
                520,
                110,
                target,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            SendMessageW(control, WM_SETFONT, font as WPARAM, 1);
            control
        };
        let edit_a = edit(10);
        let edit_b = edit(130);

        let (width, height) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hud = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            hud_class.as_ptr(),
            wide("GemVoice HUD").as_ptr(),
            WS_POPUP,
            (width - 240) / 2,
            height - 140,
            240,
            40,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        SetLayeredWindowAttributes(hud, 0, 235, LWA_ALPHA);
        ShowWindow(target, SW_SHOWNOACTIVATE);
        HUD.store(hud as isize, Ordering::Release);
        Ui {
            target: target as isize,
            edit_a: edit_a as isize,
            edit_b: edit_b as isize,
            hud: hud as isize,
            shown: &SHOWN,
        }
    }
}

unsafe fn pump() {
    // SAFETY: a standard message loop on the thread that owns the windows.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Saves what `window` draws (through `PrintWindow`, so the screen and
/// other apps are never captured) as a 32-bit BMP.
pub fn snapshot(window: isize, path: &std::path::Path) -> std::io::Result<()> {
    // SAFETY: GDI calls on our own window with buffers sized from its rect.
    let (width, height, pixels) = unsafe {
        let hwnd = window as HWND;
        let mut rect: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut rect);
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        let screen = GetDC(std::ptr::null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(memory, bitmap);
        PrintWindow(hwnd, memory, 2);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut pixels = vec![0u8; (w * h * 4).max(0) as usize];
        GetDIBits(memory, bitmap, 0, h as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        SelectObject(memory, old);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
        (w, h, pixels)
    };
    let mut file = Vec::with_capacity(54 + pixels.len());
    let size = 54 + pixels.len() as u32;
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&size.to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&54u32.to_le_bytes());
    file.extend_from_slice(&40u32.to_le_bytes());
    file.extend_from_slice(&width.to_le_bytes());
    file.extend_from_slice(&(-height).to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&32u16.to_le_bytes());
    file.extend_from_slice(&[0; 24]);
    file.extend_from_slice(&pixels);
    std::fs::write(path, file)
}
