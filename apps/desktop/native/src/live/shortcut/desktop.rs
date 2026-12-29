//! Thread-local registrations. There is no keyboard hook or background key scan.
#![allow(unsafe_code)]

use super::{
    Control, Key, Outcome, Result, Signal, Status, Surface, disabled,
    overlay::Overlay,
    target::{self, Destination, Target},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_FAILED},
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_IO},
            SystemInformation::GetTickCount,
            Threading::GetCurrentThreadId,
        },
        UI::{Accessibility::IUIAutomation2, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::BOOL,
};

const PRESS: i32 = 1;
const ESCAPE: i32 = 2;
const SHIFT_ESCAPE: i32 = 3;

struct HotKey(i32);

impl HotKey {
    fn register(id: i32, modifiers: HOT_KEY_MODIFIERS, key: VIRTUAL_KEY) -> Result<Self> {
        // SAFETY: a thread-owned id, chosen from three fixed registrations.
        unsafe { RegisterHotKey(None, id, modifiers | MOD_NOREPEAT, u32::from(key.0)) }
            .map_err(|_| "shortcut")?;
        Ok(Self(id))
    }
}

impl Drop for HotKey {
    fn drop(&mut self) {
        // SAFETY: registrations are scoped to the owning worker thread.
        unsafe {
            let _ = UnregisterHotKey(None, self.0);
        }
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balanced with the successful initialization on this thread.
        unsafe { CoUninitialize() }
    }
}

pub(super) struct Shortcut {
    key: VIRTUAL_KEY,
    _hotkey: HotKey,
    client: Option<IUIAutomation2>,
    _apartment: Option<Apartment>,
}

impl Shortcut {
    pub(super) fn register(key: Key) -> Result<Self> {
        let key = match key {
            Key::F6 => VK_F6,
            Key::F7 => VK_F7,
            Key::F8 => VK_F8,
            Key::F9 => VK_F9,
        };
        // SAFETY: a fresh worker with no existing apartment. Drop the client first.
        let apartment = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .ok()
            .map(|_| Apartment);
        let client = apartment.as_ref().and_then(|_| target::automation());
        Ok(Self {
            key,
            _hotkey: HotKey::register(PRESS, MOD_SHIFT, key)?,
            client,
            _apartment: apartment,
        })
    }

    pub(super) fn wait_for_press(&self) -> Result<bool> {
        // SAFETY: wait only on this worker's message queue. Bound the wait so
        // stop, lost polling and shutdown always wake the registration owner.
        if unsafe { MsgWaitForMultipleObjectsEx(None, 60, QS_ALLINPUT, MWMO_INPUTAVAILABLE) }
            == WAIT_FAILED
        {
            return Err("shortcut");
        }
        let events = pump()?;
        Ok(events.press && !events.cancel && input_desktop() && down(VK_SHIFT) && down(self.key))
    }

    pub(super) fn begin(&self) -> Result<Option<Hold>> {
        let escape = HotKey::register(ESCAPE, MOD_NOREPEAT, VK_ESCAPE)?;
        let shift_escape = HotKey::register(SHIFT_ESCAPE, MOD_SHIFT, VK_ESCAPE)?;
        let target = match Target::remember(self.client.as_ref()) {
            Destination::Protected => return Ok(None),
            Destination::Draft => None,
            Destination::Verified(target) => Some(target),
        };
        Ok(Some(Hold {
            key: self.key,
            target,
            overlay: Overlay::show()?,
            _escape: [escape, shift_escape],
        }))
    }
}

pub(super) struct Hold {
    key: VIRTUAL_KEY,
    target: Option<Target>,
    overlay: Overlay,
    _escape: [HotKey; 2],
}

fn interrupted() -> bool {
    !pump().is_ok_and(|events| !events.cancel && !events.press)
        || down(VK_ESCAPE)
        || !input_desktop()
}

fn retain_focus<T>(target: &mut Option<T>, focused: impl FnOnce(&T) -> bool) {
    if target.as_ref().is_some_and(|field| !focused(field)) {
        *target = None;
    }
}

impl Surface for Hold {
    fn sample(&mut self) -> Signal {
        let cancel = interrupted();
        retain_focus(&mut self.target, Target::focused);
        Signal::from_keys(down(VK_SHIFT), down(self.key), cancel)
    }

    fn paint(&self, status: Status, text: &str, levels: &[f32]) -> Result<()> {
        self.overlay
            .paint(status, text, levels, self.target.is_none())
    }

    fn insert(self, text: &str, owner: &Control) -> Outcome {
        let mut cancelled = false;
        let inserted = self.target.is_some_and(|target| {
            target.insert(text, || {
                cancelled = interrupted() || disabled(owner);
                cancelled
            })
        });
        if inserted {
            Outcome::Inserted
        } else if cancelled || disabled(owner) || interrupted() {
            Outcome::Cancelled
        } else {
            Outcome::Draft(text.to_owned())
        }
    }
}

fn down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: only the registered chord and Escape during a hold. Use the
    // current down bit, never the historical pressed-since-last-call bit.
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
}

fn input_desktop() -> bool {
    let mut active = BOOL::default();
    // SAFETY: borrowed desktop for the current thread, one BOOL output. A
    // desktop switch (including screen lock) must not count as key release.
    unsafe {
        let Ok(desktop) = GetThreadDesktop(GetCurrentThreadId()) else {
            return false;
        };
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_IO,
            Some((&raw mut active).cast()),
            size_of::<BOOL>() as u32,
            None,
        )
        .is_ok()
            && active.as_bool()
    }
}

#[derive(Default)]
struct Events {
    press: bool,
    cancel: bool,
}

fn pump() -> Result<Events> {
    let mut events = Events::default();
    let mut message = MSG::default();
    // SAFETY: dispatch only messages retrieved from this worker's own queue.
    // Reject a backlog rather than treating an old press as permission.
    unsafe {
        for _ in 0..64 {
            if !PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                return Ok(events);
            }
            match message.message {
                WM_QUIT => return Err("shortcut"),
                WM_HOTKEY => match message.wParam.0 as i32 {
                    PRESS => events.press = GetTickCount().wrapping_sub(message.time) <= 250,
                    ESCAPE | SHIFT_ESCAPE => events.cancel = true,
                    _ => (),
                },
                _ => {
                    DispatchMessageW(&message);
                }
            }
        }
    }
    Err("shortcut")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_or_unknown_focus_permanently_drops_the_original_permit() {
        let mut target = Some(7);
        retain_focus(&mut target, |original| *original == 7);
        assert_eq!(target, Some(7));
        retain_focus(&mut target, |original| *original == 8);
        retain_focus(&mut target, |original| *original == 7);
        assert_eq!(target, None);
    }
}
