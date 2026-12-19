use crate::fail::fail;
use anyhow::{Context, Result};
use herdr_ctrl_protocol::{Button, InputEvent, Modifiers};
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, ConnectionExt as _, InputFocus, MapState, Window};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const PACE: Duration = Duration::from_millis(12);
const SETTLE: Duration = Duration::from_millis(120);

const SHIFT_L: u32 = 0xffe1;
const CONTROL_L: u32 = 0xffe3;
const ALT_L: u32 = 0xffe9;
const SUPER_L: u32 = 0xffeb;

pub fn replay(display: &str, scale: f32, events: &[InputEvent]) -> Result<()> {
    let mut device = Device::open(display, scale)?;
    let result = events.iter().try_for_each(|event| device.play(event));
    device.release_held()?;
    result?;
    std::thread::sleep(SETTLE);
    Ok(())
}

struct Device {
    conn: RustConnection,
    root: Window,
    origin: (f32, f32),
    scale: f32,
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: Vec<u32>,
    held: Vec<u8>,
}

impl Device {
    fn open(display: &str, scale: f32) -> Result<Device> {
        let (conn, screen) = x11rb::connect(Some(display)).with_context(|| format!("could not connect to X display {display}"))?;
        let root = conn.setup().roots[screen].root;
        conn.xtest_get_version(2, 2)?.reply().context("the X server has no XTest extension")?;
        let window = herdr_window(&conn, root)?
            .ok_or_else(|| fail("not_found", format!("no Herdr window is mapped on {display}")))?;
        let corner = conn.translate_coordinates(window, root, 0, 0)?.reply()?;
        conn.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)?;
        let (min_keycode, max_keycode) = (conn.setup().min_keycode, conn.setup().max_keycode);
        let mapping = conn.get_keyboard_mapping(min_keycode, max_keycode - min_keycode + 1)?.reply()?;
        Ok(Device {
            conn,
            root,
            origin: (corner.dst_x as f32, corner.dst_y as f32),
            scale,
            min_keycode,
            keysyms_per_keycode: mapping.keysyms_per_keycode as usize,
            keysyms: mapping.keysyms,
            held: Vec::new(),
        })
    }

    fn play(&mut self, event: &InputEvent) -> Result<()> {
        match event {
            InputEvent::MouseMove { x, y, modifiers, .. } => {
                self.hold_modifiers(modifiers)?;
                self.move_to(*x, *y)?;
            }
            InputEvent::MouseDown { x, y, button, modifiers, .. } => {
                self.hold_modifiers(modifiers)?;
                self.move_to(*x, *y)?;
                self.fake(xproto::BUTTON_PRESS_EVENT, button_number(*button))?;
            }
            InputEvent::MouseUp { x, y, button, modifiers, .. } => {
                self.hold_modifiers(modifiers)?;
                self.move_to(*x, *y)?;
                self.fake(xproto::BUTTON_RELEASE_EVENT, button_number(*button))?;
            }
            InputEvent::Modifiers { modifiers } => self.hold_modifiers(modifiers)?,
            InputEvent::Key { keystroke } => self.stroke(keystroke)?,
            other => {
                return Err(fail("unsupported", format!("--xtest sends pointer moves, buttons and keys, and cannot send {other:?}")));
            }
        }
        std::thread::sleep(PACE);
        Ok(())
    }

    fn move_to(&self, x: f32, y: f32) -> Result<()> {
        let to_screen = |origin: f32, logical: f32| (origin + logical * self.scale).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        self.conn.xtest_fake_input(
            xproto::MOTION_NOTIFY_EVENT,
            0,
            x11rb::CURRENT_TIME,
            self.root,
            to_screen(self.origin.0, x),
            to_screen(self.origin.1, y),
            0,
        )?;
        self.conn.sync()?;
        Ok(())
    }

    fn fake(&self, kind: u8, detail: u8) -> Result<()> {
        self.conn.xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.root, 0, 0, 0)?;
        self.conn.sync()?;
        Ok(())
    }

    fn hold_modifiers(&mut self, modifiers: &Modifiers) -> Result<()> {
        let wanted: Vec<u8> = modifier_keysyms(modifiers).into_iter().map(|keysym| self.keycode(keysym).map(|(code, _)| code)).collect::<Result<_>>()?;
        for code in self.held.clone().into_iter().filter(|code| !wanted.contains(code)) {
            self.fake(xproto::KEY_RELEASE_EVENT, code)?;
        }
        for &code in wanted.iter().filter(|code| !self.held.contains(code)) {
            self.fake(xproto::KEY_PRESS_EVENT, code)?;
        }
        self.held = wanted;
        Ok(())
    }

    fn stroke(&mut self, keystroke: &str) -> Result<()> {
        let (names, key) = split_keystroke(keystroke);
        let mut modifiers = crate::modifiers(&names)?;
        let keysym = key_keysym(key).ok_or_else(|| fail("usage", format!("{key:?} in {keystroke:?} is not a key --xtest can press")))?;
        let (code, shifted) = self.keycode(keysym)?;
        modifiers.shift |= shifted;
        let extra: Vec<u8> = modifier_keysyms(&modifiers)
            .into_iter()
            .map(|keysym| self.keycode(keysym).map(|(code, _)| code))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|code| !self.held.contains(code))
            .collect();
        for &modifier in &extra {
            self.fake(xproto::KEY_PRESS_EVENT, modifier)?;
        }
        self.fake(xproto::KEY_PRESS_EVENT, code)?;
        self.fake(xproto::KEY_RELEASE_EVENT, code)?;
        for &modifier in extra.iter().rev() {
            self.fake(xproto::KEY_RELEASE_EVENT, modifier)?;
        }
        Ok(())
    }

    fn release_held(&mut self) -> Result<()> {
        for code in std::mem::take(&mut self.held).into_iter().rev() {
            self.fake(xproto::KEY_RELEASE_EVENT, code)?;
        }
        Ok(())
    }

    fn keycode(&self, keysym: u32) -> Result<(u8, bool)> {
        let columns = self.keysyms_per_keycode.max(1);
        let find = |column: usize| {
            self.keysyms
                .chunks(columns)
                .position(|row| row.get(column) == Some(&keysym))
                .map(|index| self.min_keycode + index as u8)
        };
        find(0)
            .map(|code| (code, false))
            .or_else(|| find(1).map(|code| (code, true)))
            .ok_or_else(|| fail("unsupported", format!("the X keymap has no key for keysym {keysym:#x}")))
    }
}

fn herdr_window(conn: &RustConnection, root: Window) -> Result<Option<Window>> {
    let mut largest = None;
    for window in conn.query_tree(root)?.reply()?.children {
        if conn.get_window_attributes(window)?.reply()?.map_state != MapState::VIEWABLE {
            continue;
        }
        let geometry = conn.get_geometry(window)?.reply()?;
        let area = geometry.width as u32 * geometry.height as u32;
        if largest.is_none_or(|(_, best)| area > best) {
            largest = Some((window, area));
        }
    }
    Ok(largest.map(|(window, _)| window))
}

fn button_number(button: Button) -> u8 {
    match button {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 3,
        Button::Back => 8,
        Button::Forward => 9,
    }
}

fn modifier_keysyms(modifiers: &Modifiers) -> Vec<u32> {
    [(modifiers.control, CONTROL_L), (modifiers.shift, SHIFT_L), (modifiers.alt, ALT_L), (modifiers.platform, SUPER_L)]
        .into_iter()
        .filter_map(|(held, keysym)| held.then_some(keysym))
        .collect()
}

fn split_keystroke(keystroke: &str) -> (Vec<String>, &str) {
    let mut modifiers = Vec::new();
    let mut rest = keystroke;
    while let Some((modifier, tail)) = rest.split_once('-')
        && !modifier.is_empty()
        && !tail.is_empty()
    {
        modifiers.push(modifier.to_string());
        rest = tail;
    }
    (modifiers, rest)
}

fn key_keysym(key: &str) -> Option<u32> {
    let named = match key {
        "enter" => 0xff0d,
        "escape" => 0xff1b,
        "tab" => 0xff09,
        "backspace" => 0xff08,
        "delete" => 0xffff,
        "insert" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "space" => 0x20,
        _ => {
            if let Some(number) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
                return Some(0xffbd + number);
            }
            let mut chars = key.chars();
            return match (chars.next(), chars.next()) {
                (Some(char), None) if (' '..='~').contains(&char) => Some(char as u32),
                _ => None,
            };
        }
    };
    Some(named)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystrokes_split_into_modifiers_and_key() {
        assert_eq!(split_keystroke("ctrl-shift-p"), (vec!["ctrl".into(), "shift".into()], "p"));
        assert_eq!(split_keystroke("ctrl--"), (vec!["ctrl".into()], "-"));
        assert_eq!(split_keystroke("-"), (vec![], "-"));
        assert_eq!(split_keystroke("f5"), (vec![], "f5"));
    }

    #[test]
    fn keys_map_to_x_keysyms() {
        assert_eq!(key_keysym("enter"), Some(0xff0d));
        assert_eq!(key_keysym("f1"), Some(0xffbe));
        assert_eq!(key_keysym("f12"), Some(0xffc9));
        assert_eq!(key_keysym("P"), Some(0x50));
        assert_eq!(key_keysym("ü"), None);
        assert_eq!(key_keysym("hyper"), None);
    }
}
