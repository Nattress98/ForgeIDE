//! Native window chrome: make the title bar follow the app theme.

use tauri::{AppHandle, Manager, Theme};

#[cfg(windows)]
fn parse_hex(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    // COLORREF is 0x00BBGGRR.
    Some(((v & 0xFF) << 16) | (v & 0xFF00) | (v >> 16))
}

/// Set the window theme (dark/light) and, on Windows 11, the caption colours.
#[tauri::command]
pub fn set_titlebar(app: AppHandle, dark: bool, background: String, foreground: String) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let _ = win.set_theme(Some(if dark { Theme::Dark } else { Theme::Light }));
    #[cfg(windows)]
    if let (Some(bg), Some(fg), Ok(hwnd)) =
        (parse_hex(&background), parse_hex(&foreground), win.hwnd())
    {
        dwm_colors(hwnd, bg, fg);
    }
    #[cfg(not(windows))]
    let _ = (background, foreground);
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn dwm_colors(hwnd: windows::Win32::Foundation::HWND, bg: u32, fg: u32) {
    use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
    // DWMWA_BORDER_COLOR = 34, DWMWA_CAPTION_COLOR = 35, DWMWA_TEXT_COLOR = 36
    // (Windows 11 only; failures on older builds are ignored).
    for (attr, v) in [(34, bg), (35, bg), (36, fg)] {
        // SAFETY: `v` is a live u32 and the size passed matches it.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(attr),
                std::ptr::from_ref(&v).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}
