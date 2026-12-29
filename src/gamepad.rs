//! Phase 4: gamepad navigation via XInput (Windows).
//!
//! xinput1_4.dll is loaded dynamically (libloading, already a
//! dependency) so the app still starts on a PC without it. Buttons
//! are edge-detected; dpad + left stick map to arrows, A = Enter,
//! B = Escape/back, X = search, Y = play/pause (Space), LB/RB cycle
//! tabs, Start = account/settings. Non-Windows builds are a no-op
//! (dev only; the shipped target is Windows).

use crate::app::Key;

#[derive(Debug, Clone, PartialEq)]
pub enum PadAction {
    Key(Key),
    TabPrev,
    TabNext,
    Account,
}

/// Pure button-bit mapping (XInput wButtons), unit-tested.
pub fn actions_for_buttons(prev: u16, now: u16) -> Vec<PadAction> {
    const DPAD_UP: u16 = 0x0001;
    const DPAD_DOWN: u16 = 0x0002;
    const DPAD_LEFT: u16 = 0x0004;
    const DPAD_RIGHT: u16 = 0x0008;
    const START: u16 = 0x0010;
    const LB: u16 = 0x0100;
    const RB: u16 = 0x0200;
    const A: u16 = 0x1000;
    const B: u16 = 0x2000;
    const X: u16 = 0x4000;
    const Y: u16 = 0x8000;
    let pressed = now & !prev;
    let mut out = Vec::new();
    if pressed & DPAD_UP != 0 {
        out.push(PadAction::Key(Key::Up));
    }
    if pressed & DPAD_DOWN != 0 {
        out.push(PadAction::Key(Key::Down));
    }
    if pressed & DPAD_LEFT != 0 {
        out.push(PadAction::Key(Key::Left));
    }
    if pressed & DPAD_RIGHT != 0 {
        out.push(PadAction::Key(Key::Right));
    }
    if pressed & A != 0 {
        out.push(PadAction::Key(Key::Enter));
    }
    if pressed & B != 0 {
        out.push(PadAction::Key(Key::Escape));
    }
    if pressed & X != 0 {
        out.push(PadAction::Key(Key::Char('x')));
    }
    if pressed & Y != 0 {
        out.push(PadAction::Key(Key::Space));
    }
    if pressed & LB != 0 {
        out.push(PadAction::TabPrev);
    }
    if pressed & RB != 0 {
        out.push(PadAction::TabNext);
    }
    if pressed & START != 0 {
        out.push(PadAction::Account);
    }
    out
}

/// Left-stick direction with deadzone + repeat handled by the caller
/// (edge on entering a direction).
pub fn stick_direction(x: i16, y: i16) -> Option<Key> {
    const DEAD: i32 = 12000;
    let (x, y) = (x as i32, y as i32);
    if x.abs() < DEAD && y.abs() < DEAD {
        return None;
    }
    if x.abs() > y.abs() {
        Some(if x > 0 { Key::Right } else { Key::Left })
    } else {
        Some(if y > 0 { Key::Up } else { Key::Down })
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct XInputGamepad {
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct XInputState {
        packet: u32,
        gamepad: XInputGamepad,
    }

    type GetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

    pub struct Gamepad {
        _lib: Option<libloading::Library>,
        get_state: Option<GetStateFn>,
        prev_buttons: u16,
        prev_stick: Option<Key>,
        pub connected: bool,
    }

    impl Gamepad {
        pub fn new() -> Gamepad {
            let mut lib = None;
            let mut get_state = None;
            for name in ["xinput1_4.dll", "xinput9_1_0.dll", "xinput1_3.dll"] {
                if let Ok(l) = unsafe { libloading::Library::new(name) } {
                    if let Ok(sym) = unsafe { l.get::<GetStateFn>(b"XInputGetState\0") } {
                        get_state = Some(*sym);
                        lib = Some(l);
                        break;
                    }
                }
            }
            Gamepad {
                _lib: lib,
                get_state,
                prev_buttons: 0,
                prev_stick: None,
                connected: false,
            }
        }

        pub fn poll(&mut self) -> Vec<PadAction> {
            let Some(get_state) = self.get_state else {
                return Vec::new();
            };
            let mut state = XInputState::default();
            // ERROR_SUCCESS = 0; ERROR_DEVICE_NOT_CONNECTED = 1167.
            let rc = unsafe { get_state(0, &mut state) };
            self.connected = rc == 0;
            if rc != 0 {
                self.prev_buttons = 0;
                self.prev_stick = None;
                return Vec::new();
            }
            let mut out = actions_for_buttons(self.prev_buttons, state.gamepad.buttons);
            self.prev_buttons = state.gamepad.buttons;
            let stick = stick_direction(state.gamepad.thumb_lx, state.gamepad.thumb_ly);
            if stick.is_some() && stick != self.prev_stick {
                out.push(PadAction::Key(stick.clone().unwrap()));
            }
            self.prev_stick = stick;
            out
        }

        pub fn status(&self) -> String {
            if self.get_state.is_none() {
                "XInput not available on this PC".into()
            } else if self.connected {
                "Controller connected (A select · B back · LB/RB tabs)".into()
            } else {
                "No controller connected".into()
            }
        }
    }

    // c_void kept for FFI completeness with future XInput calls.
    #[allow(dead_code)]
    fn _unused(_: *mut c_void) {}
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub struct Gamepad {
        pub connected: bool,
    }

    impl Gamepad {
        pub fn new() -> Gamepad {
            Gamepad { connected: false }
        }
        pub fn poll(&mut self) -> Vec<PadAction> {
            Vec::new()
        }
        pub fn status(&self) -> String {
            "Gamepad: XInput on Windows".into()
        }
    }
}

pub use imp::Gamepad;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_edges_only() {
        // A pressed fresh -> Enter; held -> nothing; B -> Escape.
        assert_eq!(
            actions_for_buttons(0, 0x1000),
            vec![PadAction::Key(Key::Enter)]
        );
        assert!(actions_for_buttons(0x1000, 0x1000).is_empty());
        assert_eq!(
            actions_for_buttons(0, 0x2000 | 0x0200),
            vec![PadAction::Key(Key::Escape), PadAction::TabNext]
        );
    }

    #[test]
    fn stick_deadzone_and_direction() {
        assert_eq!(stick_direction(100, 100), None);
        assert_eq!(stick_direction(30000, 0), Some(Key::Right));
        assert_eq!(stick_direction(0, -30000), Some(Key::Down));
    }
}
