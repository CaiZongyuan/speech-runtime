//! A click-through, non-activating status window on the foreground monitor.
#![allow(unsafe_code)]

use super::{Result, Status};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, RECT},
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::w,
};

pub(super) struct Overlay(HWND);

impl Overlay {
    pub(super) fn show() -> Result<Self> {
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: use a built-in class with no application pointers. Both show
        // and mouse behavior prohibit activation. The worker owns this HWND.
        unsafe {
            let display = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            if !GetMonitorInfoW(display, &mut monitor).as_bool() {
                return Err("shortcut");
            }
            let area = monitor.rcWork;
            let overlay = Self(
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                    w!("STATIC"),
                    None,
                    WS_POPUP | WS_DISABLED,
                    area.left,
                    area.top,
                    1,
                    1,
                    None,
                    None,
                    None,
                    None,
                )
                .map_err(|_| "shortcut")?,
            );
            let scale = GetDpiForWindow(overlay.0).max(96) as i32;
            let width = (384 * scale / 96).min(area.right - area.left);
            let height = 88 * scale / 96;
            SetLayeredWindowAttributes(overlay.0, COLORREF(0), 245, LWA_ALPHA)
                .map_err(|_| "shortcut")?;
            SetWindowPos(
                overlay.0,
                Some(HWND_TOPMOST),
                (area.left + area.right - width) / 2,
                area.bottom - height * 3 / 2,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .map_err(|_| "shortcut")?;
            Ok(overlay)
        }
    }

    pub(super) fn paint(
        &self,
        state: Status,
        text: &str,
        levels: &[f32],
        draft: bool,
    ) -> Result<()> {
        let mut bounds = RECT::default();
        // SAFETY: paint into a private bitmap. Restore selected GDI objects
        // before deleting them, and release the borrowed DC on every path.
        unsafe {
            GetClientRect(self.0, &mut bounds).map_err(|_| "shortcut")?;
            let dc = GetDC(Some(self.0));
            if dc.is_invalid() {
                return Err("shortcut");
            }
            let buffer = CreateCompatibleDC(Some(dc));
            let bitmap = CreateCompatibleBitmap(dc, bounds.right, bounds.bottom);
            let mut result = Err("shortcut");
            if !buffer.is_invalid() && !bitmap.is_invalid() {
                let previous = SelectObject(buffer, bitmap.into());
                draw(buffer, bounds, state, text, levels, draft);
                result = BitBlt(
                    dc,
                    0,
                    0,
                    bounds.right,
                    bounds.bottom,
                    Some(buffer),
                    0,
                    0,
                    SRCCOPY,
                )
                .map_err(|_| "shortcut");
                SelectObject(buffer, previous);
            }
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(buffer);
            ReleaseDC(Some(self.0), dc);
            result
        }
    }
}

fn draw(dc: HDC, bounds: RECT, state: Status, text: &str, levels: &[f32], draft: bool) {
    let height = bounds.bottom;
    let inset = height / 6;
    let center = height / 3;
    let step = (height / 17).max(3);
    let status = match state {
        Status::Listening => "Listening",
        Status::Finishing => "Finishing…",
        _ => "Preparing…",
    };
    let mode = if draft { " · Draft" } else { "" };
    let label = format!("{status}{mode}  ·  Esc");
    let offset = text.char_indices().rev().nth(35).map_or(0, |(i, _)| i);
    // SAFETY: the caller owns this memory DC. All rectangles and UTF-16
    // slices are valid for each synchronous drawing operation.
    unsafe {
        let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
        SetDCBrushColor(dc, COLORREF(0x241f1d));
        FillRect(dc, &bounds, brush);
        SetDCBrushColor(dc, COLORREF(0xb1e786));
        for (i, level) in levels.iter().rev().enumerate() {
            let right = bounds.right - inset - i as i32 * step;
            if right < bounds.right * 3 / 5 {
                break;
            }
            let amplitude = ((height as f32 * 0.21 * level.sqrt()) as i32).max(1);
            let bar = RECT {
                left: right - step / 2,
                right,
                top: center - amplitude,
                bottom: center + amplitude,
            };
            FillRect(dc, &bar, brush);
        }
        let font = CreateFontW(
            -height / 6,
            0,
            0,
            0,
            500,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let previous = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0xffffff));
        for (line, y, right) in [
            (label.as_str(), center, bounds.right * 3 / 5 - inset),
            (&text[offset..], height * 3 / 4, bounds.right - inset),
        ] {
            let mut rect = RECT {
                left: inset,
                top: y - inset,
                right,
                bottom: y + inset,
            };
            let mut units: Vec<_> = line.encode_utf16().collect();
            DrawTextW(
                dc,
                &mut units,
                &mut rect,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
        SelectObject(dc, previous);
        let _ = DeleteObject(font.into());
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: this is the creating thread and sole owner of the popup.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
