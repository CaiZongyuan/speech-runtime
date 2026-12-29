//! Field-bound insertion is deliberately confined to native Unicode Edit controls.
//! Read focus, accessibility flags and offsets only. Never read a field's value.
#![allow(unsafe_code)]

use std::cell::Cell;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::{
        Accessibility::{
            CUIAutomation8, HWINEVENTHOOK, IUIAutomation2, IUIAutomationElement,
            IUIAutomationValuePattern, SetWinEventHook, UIA_EditControlTypeId, UIA_ValuePatternId,
            UnhookWinEvent,
        },
        Controls::{EM_GETLIMITTEXT, EM_GETPASSWORDCHAR, EM_GETSEL, EM_REPLACESEL},
        Input::KeyboardAndMouse::IsWindowEnabled,
        WindowsAndMessaging::*,
    },
};

pub(super) fn automation() -> Option<IUIAutomation2> {
    // SAFETY: the calling worker owns a COM MTA for the lifetime of the client.
    unsafe {
        let client: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        client.SetAutoSetFocus(false).ok()?;
        client.SetConnectionTimeout(250).ok()?;
        client.SetTransactionTimeout(250).ok()?;
        Some(client)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Focus {
    window: HWND,
    field: HWND,
    process: u32,
    thread: u32,
}

impl Focus {
    fn current() -> Option<Self> {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let mut process = 0;
        // SAFETY: the foreground thread query fills a sized local structure. All
        // HWNDs are borrowed and rechecked before use. No input queues are joined.
        unsafe {
            GetGUIThreadInfo(0, &mut info).ok()?;
            let field = info.hwndFocus;
            let window = info.hwndActive;
            if field.is_invalid()
                || window.is_invalid()
                || window != GetForegroundWindow()
                || GetAncestor(field, GA_ROOT) != window
                || info.flags.0 & !GUI_CARETBLINKING.0 != 0
            {
                return None;
            }
            let thread = GetWindowThreadProcessId(field, Some(&mut process));
            if process == 0
                || process == std::process::id()
                || thread == 0
                || GetWindowThreadProcessId(window, None) != thread
            {
                return None;
            }
            Some(Self {
                window,
                field,
                thread,
                process,
            })
        }
    }
}

// Out-of-context accessibility notifications run on the registering thread.
// One active hold owns this bit. A focus round trip must also invalidate it.
thread_local! { static CHANGED: Cell<bool> = const { Cell::new(false) }; }

unsafe extern "system" fn invalidate(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    CHANGED.set(true);
}

struct Watch(Vec<HWINEVENTHOOK>);

impl Watch {
    fn start(focus: Focus) -> Option<Self> {
        let mut watch = Self(Vec::new());
        CHANGED.set(false);
        for event in [
            EVENT_SYSTEM_FOREGROUND,
            EVENT_OBJECT_FOCUS,
            EVENT_OBJECT_DESTROY,
            EVENT_OBJECT_STATECHANGE,
            EVENT_OBJECT_VALUECHANGE,
        ] {
            // SAFETY: one event type, only the candidate GUI thread. The static
            // callback saves no event data and the owner pumps and removes it.
            let hook = unsafe {
                SetWinEventHook(
                    event,
                    event,
                    None,
                    Some(invalidate),
                    focus.process,
                    focus.thread,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if hook.is_invalid() {
                return None;
            }
            watch.0.push(hook);
        }
        Some(watch)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for hook in self.0.drain(..) {
            // SAFETY: each successful registration is removed once on its thread.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

#[derive(Debug, PartialEq)]
struct Edit {
    style: i32,
    length: usize,
    caret: usize,
    limit: usize,
}

impl Edit {
    fn style(field: HWND) -> Option<i32> {
        let mut class = [0; 64];
        // SAFETY: read-only Win32 queries and a caller-sized UTF-16 buffer.
        unsafe {
            let count = GetClassNameW(field, &mut class);
            if count != 4
                || !String::from_utf16_lossy(&class[..4]).eq_ignore_ascii_case("Edit")
                || !IsWindowUnicode(field).as_bool()
                || !IsWindowVisible(field).as_bool()
                || !IsWindowEnabled(field).as_bool()
            {
                return None;
            }
            Some(GetWindowLongW(field, GWL_STYLE))
        }
    }

    fn read(field: HWND) -> Option<Self> {
        let style = Self::style(field)?;
        if !writable(style, query(field, EM_GETPASSWORDCHAR)?) {
            return None;
        }
        let length = query(field, WM_GETTEXTLENGTH)?;
        let limit = query(field, EM_GETLIMITTEXT)?;
        let caret = collapsed_caret(query(field, EM_GETSEL)?, length)?;
        Some(Self {
            style,
            length,
            caret,
            limit,
        })
    }
}

fn writable(style: i32, mask: usize) -> bool {
    mask == 0
        && style != 0
        && style & (ES_READONLY | ES_PASSWORD | ES_NUMBER | ES_UPPERCASE | ES_LOWERCASE) == 0
}

fn collapsed_caret(selection: usize, length: usize) -> Option<usize> {
    // EM_GETSEL returns -1 if either offset does not fit in its packed result.
    let start = selection & 0xffff;
    (selection < u32::MAX as usize && start == selection >> 16 && start <= length).then_some(start)
}

const TIMEOUT: SEND_MESSAGE_TIMEOUT_FLAGS =
    SEND_MESSAGE_TIMEOUT_FLAGS(SMTO_ABORTIFHUNG.0 | SMTO_BLOCK.0 | SMTO_ERRORONEXIT.0);

fn query(field: HWND, message: u32) -> Option<usize> {
    let mut result = 0;
    // SAFETY: only synchronous system queries with no pointer arguments, to
    // the previously identified Edit. A zero dispatch result means failure.
    let sent = unsafe {
        SendMessageTimeoutW(
            field,
            message,
            WPARAM(0),
            LPARAM(0),
            TIMEOUT,
            75,
            Some(&mut result),
        )
    };
    (sent.0 != 0).then_some(result)
}

pub(super) struct Target {
    focus: Focus,
    edit: Edit,
    client: IUIAutomation2,
    element: IUIAutomationElement,
    _watch: Watch,
}

pub(super) enum Destination {
    Protected,
    Verified(Target),
    Draft,
}

impl Target {
    pub(super) fn remember(client: Option<&IUIAutomation2>) -> Destination {
        Self::inspect(client).unwrap_or(Destination::Draft)
    }

    fn inspect(client: Option<&IUIAutomation2>) -> Option<Destination> {
        let focus = Focus::current()?;
        let watch = Watch::start(focus);
        if let Some(style) = Edit::style(focus.field)
            && (style & ES_PASSWORD != 0 || query(focus.field, EM_GETPASSWORDCHAR)? != 0)
        {
            return Some(Destination::Protected);
        }
        let client = client?;
        // SAFETY: these are metadata reads on the worker's live COM apartment.
        let element = unsafe {
            let element = client.GetFocusedElement().ok()?;
            if element.CurrentIsPassword().ok()?.as_bool() {
                return Some(Destination::Protected);
            }
            element
        };
        if !accessible(focus, &element)? {
            return None;
        }
        let edit = Edit::read(focus.field)?;
        let target = Self {
            focus,
            edit,
            client: client.clone(),
            element,
            _watch: watch?,
        };
        target.focused().then_some(Destination::Verified(target))
    }

    pub(super) fn focused(&self) -> bool {
        !CHANGED.get() && Focus::current() == Some(self.focus)
    }

    fn verify(&self) -> bool {
        if !self.focused() {
            return false;
        }
        // SAFETY: both elements and the automation client belong to this MTA.
        unsafe {
            let Ok(current) = self.client.GetFocusedElement() else {
                return false;
            };
            self.client
                .CompareElements(&self.element, &current)
                .is_ok_and(|same| same.as_bool())
                && accessible(self.focus, &current) == Some(true)
        }
    }

    pub(super) fn insert(self, text: &str, cancelled: impl FnOnce() -> bool) -> bool {
        let units: Vec<_> = text.encode_utf16().chain([0]).collect();
        let Some(length) = self.edit.length.checked_add(units.len() - 1) else {
            return false;
        };
        let field = self.focus.field;
        if length > self.edit.limit
            || !self.verify()
            || Edit::read(field).as_ref() != Some(&self.edit)
            || cancelled()
            || !self.focused()
        {
            return false;
        }
        // SAFETY: EM_REPLACESEL is a synchronous system-marshalled message to
        // this exact foreign Unicode Edit. The NUL-terminated buffer stays live
        // for the call. Allow undo. A timeout is ambiguous and is never retried.
        let sent = unsafe {
            SendMessageTimeoutW(
                field,
                EM_REPLACESEL,
                WPARAM(1),
                LPARAM(units.as_ptr() as isize),
                TIMEOUT,
                250,
                None,
            )
        };
        sent.0 != 0 && query(field, WM_GETTEXTLENGTH) == Some(length)
    }
}

struct Properties {
    process: u32,
    field: HWND,
    edit: bool,
    focused: bool,
    enabled: bool,
    offscreen: bool,
    password: bool,
    read_only: bool,
}

impl Properties {
    fn permits(&self, focus: Focus) -> bool {
        self.process == focus.process
            && self.field == focus.field
            && self.edit
            && self.focused
            && self.enabled
            && !self.offscreen
            && !self.password
            && !self.read_only
    }
}

fn accessible(focus: Focus, element: &IUIAutomationElement) -> Option<bool> {
    // SAFETY: all calls are metadata queries on the worker's COM objects. The
    // Value pattern is used only for its read-only flag, never Get/SetValue.
    unsafe {
        let value: IUIAutomationValuePattern =
            element.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        let properties = Properties {
            process: element.CurrentProcessId().ok()? as u32,
            field: element.CurrentNativeWindowHandle().ok()?,
            edit: element.CurrentControlType().ok()? == UIA_EditControlTypeId,
            focused: element.CurrentHasKeyboardFocus().ok()?.as_bool(),
            enabled: element.CurrentIsEnabled().ok()?.as_bool(),
            offscreen: element.CurrentIsOffscreen().ok()?.as_bool(),
            password: element.CurrentIsPassword().ok()?.as_bool(),
            read_only: value.CurrentIsReadOnly().ok()?.as_bool(),
        };
        Some(properties.permits(focus))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_must_confirm_the_exact_visible_writable_edit() {
        let focus = Focus {
            process: 42,
            thread: 5,
            window: HWND(1 as _),
            field: HWND(2 as _),
        };
        let original = Properties {
            process: 42,
            field: focus.field,
            edit: true,
            focused: true,
            enabled: true,
            offscreen: false,
            password: false,
            read_only: false,
        };
        assert!(original.permits(focus));
        for changed in [
            Properties {
                process: 7,
                ..original
            },
            Properties {
                field: focus.window,
                ..original
            },
            Properties {
                edit: false,
                ..original
            },
            Properties {
                focused: false,
                ..original
            },
            Properties {
                enabled: false,
                ..original
            },
            Properties {
                offscreen: true,
                ..original
            },
            Properties {
                password: true,
                ..original
            },
            Properties {
                read_only: true,
                ..original
            },
        ] {
            assert!(!changed.permits(focus));
        }
    }

    #[test]
    fn masked_or_restricted_styles_and_selections_are_never_replaced() {
        let style = WS_VISIBLE.0 as i32;
        assert!(writable(style, 0));
        for restricted in [
            ES_PASSWORD,
            ES_READONLY,
            ES_NUMBER,
            ES_UPPERCASE,
            ES_LOWERCASE,
        ] {
            assert!(!writable(style | restricted, 0));
        }
        assert!(!writable(style, 42));
        assert!(!writable(0, 0));
        assert_eq!(collapsed_caret(0x0003_0003, 5), Some(3));
        assert_eq!(collapsed_caret(0x0004_0003, 5), None);
        assert_eq!(collapsed_caret(0x0003_0003, 2), None);
        assert_eq!(collapsed_caret(u32::MAX as usize, 65535), None);
    }
}
