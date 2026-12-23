//! VT/ANSI keyboard and paste input encoder.
//!
//! Translates `cpui` shortcuts into the byte sequences a terminal application
//! expects on the pty, and normalizes pasted text into terminal input. The
//! encoder is deliberately stateless: the only terminal state it consults is
//! [`TermMode`], which carries the application-controlled flags
//! (`APP_CURSOR`, `BRACKETED_PASTE`).

use alacritty_terminal::term::TermMode;
use cpui::{Key, KeyCode, Mods, Shortcut};

/// Encodes a keyboard shortcut into the bytes to write to the pty.
///
/// Returns `None` when the shortcut is not terminal input and should be left
/// alone: plain printable characters and plain Space are delivered through
/// `ui.input().text` (which also covers IME composition), and synthetic
/// editing actions (`SelectAll`, `Copy`, `Undo`, ...) are handled by the UI
/// rather than the terminal.
pub fn encode_shortcut(shortcut: Shortcut, mode: TermMode) -> Option<Vec<u8>> {
    let Mods {
        cmd,
        ctrl,
        alt,
        shift,
    } = shortcut.mods;

    // Command is a host-UI modifier, never terminal input.
    if cmd {
        return None;
    }

    match shortcut.key {
        KeyCode::Char(c) => encode_char(c, ctrl, alt, shift),
        KeyCode::Named(key) => encode_named(key, ctrl, alt, shift, mode),
    }
}

/// Encodes a character key. Without Control or Alt the character is text
/// input and is left for `ui.input().text`.
fn encode_char(c: char, ctrl: bool, alt: bool, shift: bool) -> Option<Vec<u8>> {
    if ctrl {
        let mut bytes = Vec::with_capacity(2);
        if alt {
            bytes.push(0x1b);
        }
        bytes.push(control_byte(c)?);
        Some(bytes)
    } else if alt {
        let mut bytes = Vec::with_capacity(5);
        bytes.push(0x1b);
        let c = if shift && c.is_ascii_alphabetic() {
            c.to_ascii_uppercase()
        } else {
            c
        };
        let mut buf = [0u8; 4];
        bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        Some(bytes)
    } else {
        // Plain (and Shift-modified) printable characters travel through
        // `input.text`; nothing to encode here.
        let _ = shift;
        None
    }
}

/// The control byte produced by Control + `c`, if the key has one.
///
/// Note that `cpui` hands out characters in their *unshifted* form (`1`, not
/// `!`), so the digit row maps to the punctuation printed above it.
fn control_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' | 'A'..='Z' => Some(c.to_ascii_lowercase() as u8 - b'a' + 1),
        '@' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// Encodes a named key.
fn encode_named(key: Key, ctrl: bool, alt: bool, shift: bool, mode: TermMode) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match key {
        Key::Space => match (ctrl, alt) {
            (false, false) => return None,
            (true, false) => out.push(0x00),
            (false, true) => out.extend_from_slice(b"\x1b "),
            (true, true) => out.extend_from_slice(&[0x1b, 0x00]),
        },
        Key::Enter => {
            if alt {
                out.push(0x1b);
            }
            out.push(b'\r');
        }
        Key::Tab => {
            if shift {
                out.extend_from_slice(b"\x1b[Z");
            } else {
                if alt {
                    out.push(0x1b);
                }
                out.push(b'\t');
            }
        }
        Key::Backspace => {
            if alt {
                out.push(0x1b);
            }
            out.push(if ctrl { 0x08 } else { 0x7f });
        }
        Key::Escape => {
            out.push(0x1b);
            if alt {
                out.push(0x1b);
            }
        }
        Key::Up | Key::Down | Key::Right | Key::Left => {
            let ch = match key {
                Key::Up => 'A',
                Key::Down => 'B',
                Key::Right => 'C',
                Key::Left => 'D',
                _ => unreachable!(),
            };
            if let Some(modifier) = modifier_param(shift, alt, ctrl) {
                out.extend_from_slice(format!("\x1b[1;{modifier}{ch}").as_bytes());
            } else if mode.contains(TermMode::APP_CURSOR) {
                out.extend_from_slice(format!("\x1bO{ch}").as_bytes());
            } else {
                out.extend_from_slice(format!("\x1b[{ch}").as_bytes());
            }
        }
        Key::Home | Key::End => {
            let ch = if key == Key::Home { 'H' } else { 'F' };
            if let Some(modifier) = modifier_param(shift, alt, ctrl) {
                out.extend_from_slice(format!("\x1b[1;{modifier}{ch}").as_bytes());
            } else if mode.contains(TermMode::APP_CURSOR) {
                out.extend_from_slice(format!("\x1bO{ch}").as_bytes());
            } else {
                out.extend_from_slice(format!("\x1b[{ch}").as_bytes());
            }
        }
        Key::Insert | Key::Delete | Key::PageUp | Key::PageDown => {
            let code = match key {
                Key::Insert => 2,
                Key::Delete => 3,
                Key::PageUp => 5,
                Key::PageDown => 6,
                _ => unreachable!(),
            };
            match modifier_param(shift, alt, ctrl) {
                Some(modifier) => {
                    out.extend_from_slice(format!("\x1b[{code};{modifier}~").as_bytes());
                }
                None => out.extend_from_slice(format!("\x1b[{code}~").as_bytes()),
            }
        }
        Key::F1 | Key::F2 | Key::F3 | Key::F4 => {
            let ch = match key {
                Key::F1 => 'P',
                Key::F2 => 'Q',
                Key::F3 => 'R',
                Key::F4 => 'S',
                _ => unreachable!(),
            };
            match modifier_param(shift, alt, ctrl) {
                Some(modifier) => {
                    out.extend_from_slice(format!("\x1b[1;{modifier}{ch}").as_bytes());
                }
                None => out.extend_from_slice(format!("\x1bO{ch}").as_bytes()),
            }
        }
        Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12 => {
            let code = match key {
                Key::F5 => 15,
                Key::F6 => 17,
                Key::F7 => 18,
                Key::F8 => 19,
                Key::F9 => 20,
                Key::F10 => 21,
                Key::F11 => 23,
                Key::F12 => 24,
                _ => unreachable!(),
            };
            match modifier_param(shift, alt, ctrl) {
                Some(modifier) => {
                    out.extend_from_slice(format!("\x1b[{code};{modifier}~").as_bytes());
                }
                None => out.extend_from_slice(format!("\x1b[{code}~").as_bytes()),
            }
        }
        // Synthetic editing actions and any future variant that this encoder
        // does not know about are not terminal input.
        Key::SelectAll
        | Key::Copy
        | Key::Cut
        | Key::Undo
        | Key::Redo
        | Key::WordLeft
        | Key::WordRight
        | _ => return None,
    }
    Some(out)
}

/// The xterm modifier parameter (`1 + shift + 2*alt + 4*ctrl`), or `None`
/// when no modifier is held (the unmodified encoding has no parameter).
fn modifier_param(shift: bool, alt: bool, ctrl: bool) -> Option<u8> {
    let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    (modifier > 1).then_some(modifier)
}

/// Encodes pasted text for the pty.
///
/// Both `\r\n` and bare `\n` are normalized to a single `\r` (what pressing
/// Enter sends); a lone `\r` (classic Mac endings, not seen from Windows
/// clipboards) is left as is. When the application enabled bracketed paste
/// the text is wrapped in the `ESC[200~` / `ESC[201~` guards so it cannot
/// trigger the application's own key bindings.
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
    let mut out = Vec::with_capacity(text.len() + if bracketed { 12 } else { 0 });
    if bracketed {
        out.extend_from_slice(b"\x1b[200~");
    }
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                // Consume the `\n` of `\r\n` so the pair is one line ending.
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(b'\r');
            }
            '\n' => out.push(b'\r'),
            _ => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    if bracketed {
        out.extend_from_slice(b"\x1b[201~");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::TermMode;
    use cpui::{Mods, Shortcut};

    fn normal() -> TermMode {
        TermMode::empty()
    }

    fn app_cursor() -> TermMode {
        TermMode::APP_CURSOR
    }

    fn key(key: Key) -> Shortcut {
        Shortcut::new(key)
    }

    fn ch(c: char) -> Shortcut {
        Shortcut::new(c)
    }

    fn with_mods(
        mut shortcut: Shortcut,
        ctrl: bool,
        alt: bool,
        shift: bool,
        cmd: bool,
    ) -> Shortcut {
        shortcut.mods = Mods {
            cmd,
            ctrl,
            alt,
            shift,
        };
        shortcut
    }

    fn ctrl(key: impl Into<KeyCode>) -> Shortcut {
        with_mods(Shortcut::new(key), true, false, false, false)
    }

    fn ctrl_shift(key: impl Into<KeyCode>) -> Shortcut {
        with_mods(Shortcut::new(key), true, false, true, false)
    }

    fn ctrl_alt(key: impl Into<KeyCode>) -> Shortcut {
        with_mods(Shortcut::new(key), true, true, false, false)
    }

    fn alt(key: impl Into<KeyCode>) -> Shortcut {
        with_mods(Shortcut::new(key), false, true, false, false)
    }

    fn alt_shift(key: impl Into<KeyCode>) -> Shortcut {
        with_mods(Shortcut::new(key), false, true, true, false)
    }

    fn shift(key: impl Into<KeyCode>) -> Shortcut {
        with_mods(Shortcut::new(key), false, false, true, false)
    }

    // ---------------------------------------------------------------------
    // Plain characters
    // ---------------------------------------------------------------------

    #[test]
    fn plain_printable_chars_are_left_to_text_input() {
        for c in ['a', 'z', 'A', 'Z', '1', '!', ' ', 'é', '中', '😀'] {
            assert_eq!(
                encode_shortcut(ch(c), normal()),
                None,
                "plain char {c:?} should not be encoded"
            );
            assert_eq!(
                encode_shortcut(ch(c), app_cursor()),
                None,
                "charmode must not turn typed chars into escapes"
            );
        }
    }

    #[test]
    fn shift_alone_on_char_still_returns_none() {
        assert_eq!(encode_shortcut(shift('a'), normal()), None);
        assert_eq!(encode_shortcut(shift('A'), normal()), None);
        assert_eq!(encode_shortcut(shift('1'), normal()), None);
    }

    #[test]
    fn cmd_modifier_is_never_terminal_input() {
        assert_eq!(
            encode_shortcut(with_mods(ch('a'), false, false, false, true), normal()),
            None
        );
        assert_eq!(
            encode_shortcut(with_mods(ch('c'), true, false, false, true), normal()),
            None
        );
        assert_eq!(
            encode_shortcut(
                with_mods(key(Key::Enter), false, false, false, true),
                normal()
            ),
            None
        );
        assert_eq!(
            encode_shortcut(with_mods(key(Key::F5), false, false, false, true), normal()),
            None
        );
    }

    // ---------------------------------------------------------------------
    // Space
    // ---------------------------------------------------------------------

    #[test]
    fn plain_space_returns_none() {
        assert_eq!(encode_shortcut(key(Key::Space), normal()), None);
        assert_eq!(encode_shortcut(shift(Key::Space), normal()), None);
        assert_eq!(encode_shortcut(key(Key::Space), app_cursor()), None);
    }

    #[test]
    fn ctrl_space_is_nul() {
        assert_eq!(
            encode_shortcut(ctrl(Key::Space), normal()),
            Some(vec![0x00])
        );
    }

    #[test]
    fn alt_space_is_esc_space() {
        assert_eq!(
            encode_shortcut(alt(Key::Space), normal()),
            Some(b"\x1b ".to_vec())
        );
    }

    #[test]
    fn ctrl_alt_space_is_esc_nul() {
        assert_eq!(
            encode_shortcut(ctrl_alt(Key::Space), normal()),
            Some(vec![0x1b, 0x00])
        );
    }

    // ---------------------------------------------------------------------
    // Ctrl combinations
    // ---------------------------------------------------------------------

    #[test]
    fn ctrl_letters_map_to_control_bytes() {
        for (c, expected) in [
            ('a', 0x01u8),
            ('b', 0x02),
            ('g', 0x07),
            ('h', 0x08),
            ('i', 0x09),
            ('m', 0x0d),
            ('z', 0x1a),
        ] {
            assert_eq!(
                encode_shortcut(ctrl(c), normal()),
                Some(vec![expected]),
                "ctrl+{c}"
            );
        }
    }

    #[test]
    fn ctrl_uppercase_letters_match_lowercase() {
        for (c, expected) in [('A', 0x01u8), ('H', 0x08), ('M', 0x0d), ('Z', 0x1a)] {
            assert_eq!(
                encode_shortcut(ctrl(c), normal()),
                Some(vec![expected]),
                "ctrl+{c}"
            );
        }
        // Every ASCII letter speaks one mapping regardless of its case.
        for b in b'a'..=b'z' {
            let upper = b.to_ascii_uppercase() as char;
            assert_eq!(
                encode_shortcut(ctrl(b as char), normal()),
                encode_shortcut(ctrl(upper), normal())
            );
        }
    }

    #[test]
    fn ctrl_shift_letter_is_still_the_control_byte() {
        assert_eq!(encode_shortcut(ctrl_shift('c'), normal()), Some(vec![0x03]));
    }

    #[test]
    fn ctrl_alt_letter_prefixes_escape() {
        assert_eq!(
            encode_shortcut(ctrl_alt('a'), normal()),
            Some(vec![0x1b, 0x01])
        );
        assert_eq!(
            encode_shortcut(ctrl_alt('z'), normal()),
            Some(vec![0x1b, 0x1a])
        );
    }

    #[test]
    fn ctrl_punctuation_standard_mappings() {
        let cases: &[(char, u8)] = &[
            ('@', 0x00),
            ('2', 0x00),
            ('[', 0x1b),
            ('3', 0x1b),
            ('\\', 0x1c),
            ('4', 0x1c),
            (']', 0x1d),
            ('5', 0x1d),
            ('^', 0x1e),
            ('6', 0x1e),
            ('_', 0x1f),
            ('-', 0x1f),
            ('7', 0x1f),
            ('?', 0x7f),
            ('8', 0x7f),
        ];
        for &(c, expected) in cases {
            assert_eq!(
                encode_shortcut(ctrl(c), normal()),
                Some(vec![expected]),
                "ctrl+{c}"
            );
        }
    }

    #[test]
    fn ctrl_alt_punctuation_prefixes_escape() {
        assert_eq!(
            encode_shortcut(ctrl_alt('@'), normal()),
            Some(vec![0x1b, 0x00])
        );
        assert_eq!(
            encode_shortcut(ctrl_alt('['), normal()),
            Some(vec![0x1b, 0x1b])
        );
        assert_eq!(
            encode_shortcut(ctrl_alt('_'), normal()),
            Some(vec![0x1b, 0x1f])
        );
        assert_eq!(
            encode_shortcut(ctrl_alt('?'), normal()),
            Some(vec![0x1b, 0x7f])
        );
    }

    #[test]
    fn ctrl_with_unmapped_char_returns_none() {
        // Digits/symbols with no control meaning and non-ASCII characters are
        // not mapped.
        assert_eq!(encode_shortcut(ctrl('9'), normal()), None);
        assert_eq!(encode_shortcut(ctrl('0'), normal()), None);
        assert_eq!(encode_shortcut(ctrl('+'), normal()), None);
        assert_eq!(encode_shortcut(ctrl('é'), normal()), None);
        assert_eq!(encode_shortcut(ctrl('中'), normal()), None);
    }

    // ---------------------------------------------------------------------
    // Alt combinations
    // ---------------------------------------------------------------------

    #[test]
    fn alt_char_is_escape_prefixed_utf8() {
        assert_eq!(encode_shortcut(alt('x'), normal()), Some(b"\x1bx".to_vec()));
        assert_eq!(encode_shortcut(alt('b'), normal()), Some(b"\x1bb".to_vec()));
        assert_eq!(encode_shortcut(alt('.'), normal()), Some(b"\x1b.".to_vec()));
        assert_eq!(
            encode_shortcut(alt('é'), normal()),
            Some(b"\x1b\xc3\xa9".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt('中'), normal()),
            Some(b"\x1b\xe4\xb8\xad".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt('😀'), normal()),
            Some(b"\x1b\xf0\x9f\x98\x80".to_vec())
        );
    }

    #[test]
    fn alt_shift_letter_uppercases_ascii() {
        assert_eq!(
            encode_shortcut(alt_shift('b'), normal()),
            Some(b"\x1bB".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt_shift('z'), normal()),
            Some(b"\x1bZ".to_vec())
        );
        // Already-uppercase input is unchanged.
        assert_eq!(
            encode_shortcut(alt_shift('B'), normal()),
            Some(b"\x1bB".to_vec())
        );
    }

    #[test]
    fn alt_shift_non_alphabetic_does_not_uppercase() {
        assert_eq!(
            encode_shortcut(alt_shift('1'), normal()),
            Some(b"\x1b1".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt_shift('.'), normal()),
            Some(b"\x1b.".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt_shift('é'), normal()),
            Some(b"\x1b\xc3\xa9".to_vec())
        );
    }

    // ---------------------------------------------------------------------
    // Named keys
    // ---------------------------------------------------------------------

    #[test]
    fn enter_and_alt_enter() {
        assert_eq!(
            encode_shortcut(key(Key::Enter), normal()),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt(Key::Enter), normal()),
            Some(b"\x1b\r".to_vec())
        );
    }

    #[test]
    fn tab_and_shift_tab() {
        assert_eq!(
            encode_shortcut(key(Key::Tab), normal()),
            Some(b"\t".to_vec())
        );
        assert_eq!(
            encode_shortcut(shift(Key::Tab), normal()),
            Some(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt(Key::Tab), normal()),
            Some(b"\x1b\t".to_vec())
        );
    }

    #[test]
    fn backspace_variants() {
        assert_eq!(
            encode_shortcut(key(Key::Backspace), normal()),
            Some(b"\x7f".to_vec())
        );
        assert_eq!(
            encode_shortcut(ctrl(Key::Backspace), normal()),
            Some(vec![0x08])
        );
        assert_eq!(
            encode_shortcut(alt(Key::Backspace), normal()),
            Some(vec![0x1b, 0x7f])
        );
        assert_eq!(
            encode_shortcut(ctrl_alt(Key::Backspace), normal()),
            Some(vec![0x1b, 0x08])
        );
    }

    #[test]
    fn escape_variants() {
        assert_eq!(
            encode_shortcut(key(Key::Escape), normal()),
            Some(vec![0x1b])
        );
        assert_eq!(
            encode_shortcut(alt(Key::Escape), normal()),
            Some(b"\x1b\x1b".to_vec())
        );
    }

    // ---------------------------------------------------------------------
    // Arrows / Home / End in normal and application-cursor modes
    // ---------------------------------------------------------------------

    #[test]
    fn arrows_normal_mode() {
        assert_eq!(
            encode_shortcut(key(Key::Up), normal()),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::Down), normal()),
            Some(b"\x1b[B".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::Right), normal()),
            Some(b"\x1b[C".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::Left), normal()),
            Some(b"\x1b[D".to_vec())
        );
    }

    #[test]
    fn arrows_app_cursor_mode() {
        assert_eq!(
            encode_shortcut(key(Key::Up), app_cursor()),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::Down), app_cursor()),
            Some(b"\x1bOB".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::Right), app_cursor()),
            Some(b"\x1bOC".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::Left), app_cursor()),
            Some(b"\x1bOD".to_vec())
        );
    }

    #[test]
    fn home_end_normal_and_app_cursor_mode() {
        assert_eq!(
            encode_shortcut(key(Key::Home), normal()),
            Some(b"\x1b[H".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::End), normal()),
            Some(b"\x1b[F".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::Home), app_cursor()),
            Some(b"\x1bOH".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::End), app_cursor()),
            Some(b"\x1bOF".to_vec())
        );
    }

    #[test]
    fn app_cursor_only_affects_cursor_keys() {
        // Insert/Delete/PageUp/PageDown and F-keys ignore APP_CURSOR.
        let keys = [
            Key::Insert,
            Key::Delete,
            Key::PageUp,
            Key::PageDown,
            Key::F1,
            Key::F5,
            Key::F12,
        ];
        for k in keys {
            assert_eq!(
                encode_shortcut(key(k), normal()),
                encode_shortcut(key(k), app_cursor()),
                "{k:?} should be identical in both modes"
            );
        }
    }

    // ---------------------------------------------------------------------
    // Modified cursor keys
    // ---------------------------------------------------------------------

    #[test]
    fn modified_arrows_use_xterm_parameters() {
        // Shift=2, Alt=3, Ctrl=5, Ctrl+Alt=7, Ctrl+Shift=6.
        let cases: &[(Mods, &str)] = &[
            (
                Mods {
                    shift: true,
                    ..Mods::default()
                },
                "2",
            ),
            (
                Mods {
                    alt: true,
                    ..Mods::default()
                },
                "3",
            ),
            (
                Mods {
                    ctrl: true,
                    ..Mods::default()
                },
                "5",
            ),
            (
                Mods {
                    ctrl: true,
                    alt: true,
                    ..Mods::default()
                },
                "7",
            ),
            (
                Mods {
                    ctrl: true,
                    shift: true,
                    ..Mods::default()
                },
                "6",
            ),
            (
                Mods {
                    ctrl: true,
                    alt: true,
                    shift: true,
                    ..Mods::default()
                },
                "8",
            ),
        ];
        for (mods, param) in cases {
            for (k, ch) in [
                (Key::Up, 'A'),
                (Key::Down, 'B'),
                (Key::Right, 'C'),
                (Key::Left, 'D'),
            ] {
                let s = Shortcut {
                    mods: *mods,
                    key: KeyCode::Named(k),
                };
                let expected = format!("\x1b[1;{param}{ch}");
                // Modified encodings are the same in both cursor modes.
                assert_eq!(
                    encode_shortcut(s, normal()),
                    Some(expected.as_bytes().to_vec()),
                    "{s}"
                );
                assert_eq!(
                    encode_shortcut(s, app_cursor()),
                    Some(expected.as_bytes().to_vec()),
                    "{s}"
                );
            }
        }
    }

    #[test]
    fn modified_home_end_use_xterm_parameters() {
        let shift_home = Shortcut {
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
            key: KeyCode::Named(Key::Home),
        };
        let ctrl_end = Shortcut {
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            key: KeyCode::Named(Key::End),
        };
        let alt_end = Shortcut {
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
            key: KeyCode::Named(Key::End),
        };
        assert_eq!(
            encode_shortcut(shift_home, normal()),
            Some(b"\x1b[1;2H".to_vec())
        );
        assert_eq!(
            encode_shortcut(shift_home, app_cursor()),
            Some(b"\x1b[1;2H".to_vec())
        );
        assert_eq!(
            encode_shortcut(ctrl_end, normal()),
            Some(b"\x1b[1;5F".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt_end, app_cursor()),
            Some(b"\x1b[1;3F".to_vec())
        );
    }

    // ---------------------------------------------------------------------
    // Insert / Delete / PageUp / PageDown
    // ---------------------------------------------------------------------

    #[test]
    fn editing_keys_unmodified() {
        assert_eq!(
            encode_shortcut(key(Key::Insert), normal()),
            Some(b"\x1b[2~".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::Delete), normal()),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::PageUp), normal()),
            Some(b"\x1b[5~".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::PageDown), normal()),
            Some(b"\x1b[6~".to_vec())
        );
    }

    #[test]
    fn editing_keys_modified() {
        assert_eq!(
            encode_shortcut(shift(Key::Delete), normal()),
            Some(b"\x1b[3;2~".to_vec())
        );
        assert_eq!(
            encode_shortcut(ctrl(Key::PageUp), normal()),
            Some(b"\x1b[5;5~".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt(Key::PageDown), normal()),
            Some(b"\x1b[6;3~".to_vec())
        );
        assert_eq!(
            encode_shortcut(ctrl_alt(Key::Insert), normal()),
            Some(b"\x1b[2;7~".to_vec())
        );
    }

    // ---------------------------------------------------------------------
    // Function keys
    // ---------------------------------------------------------------------

    #[test]
    fn f1_to_f4_unmodified() {
        assert_eq!(
            encode_shortcut(key(Key::F1), normal()),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::F2), normal()),
            Some(b"\x1bOQ".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::F3), normal()),
            Some(b"\x1bOR".to_vec())
        );
        assert_eq!(
            encode_shortcut(key(Key::F4), normal()),
            Some(b"\x1bOS".to_vec())
        );
    }

    #[test]
    fn f1_to_f4_modified() {
        assert_eq!(
            encode_shortcut(shift(Key::F1), normal()),
            Some(b"\x1b[1;2P".to_vec())
        );
        assert_eq!(
            encode_shortcut(ctrl(Key::F2), normal()),
            Some(b"\x1b[1;5Q".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt(Key::F3), normal()),
            Some(b"\x1b[1;3R".to_vec())
        );
        assert_eq!(
            encode_shortcut(ctrl_alt(Key::F4), normal()),
            Some(b"\x1b[1;7S".to_vec())
        );
    }

    #[test]
    fn f5_to_f12_unmodified() {
        let cases: &[(Key, &str)] = &[
            (Key::F5, "\x1b[15~"),
            (Key::F6, "\x1b[17~"),
            (Key::F7, "\x1b[18~"),
            (Key::F8, "\x1b[19~"),
            (Key::F9, "\x1b[20~"),
            (Key::F10, "\x1b[21~"),
            (Key::F11, "\x1b[23~"),
            (Key::F12, "\x1b[24~"),
        ];
        for &(k, expected) in cases {
            assert_eq!(
                encode_shortcut(key(k), normal()),
                Some(expected.as_bytes().to_vec()),
                "{k:?}"
            );
        }
    }

    #[test]
    fn f5_to_f12_modified() {
        assert_eq!(
            encode_shortcut(shift(Key::F5), normal()),
            Some(b"\x1b[15;2~".to_vec())
        );
        assert_eq!(
            encode_shortcut(ctrl(Key::F6), normal()),
            Some(b"\x1b[17;5~".to_vec())
        );
        assert_eq!(
            encode_shortcut(alt(Key::F8), normal()),
            Some(b"\x1b[19;3~".to_vec())
        );
        assert_eq!(
            encode_shortcut(ctrl_alt(Key::F12), normal()),
            Some(b"\x1b[24;7~".to_vec())
        );
    }

    #[test]
    fn function_keys_ignore_app_cursor_mode() {
        for k in [
            Key::F1,
            Key::F2,
            Key::F3,
            Key::F4,
            Key::F5,
            Key::F6,
            Key::F7,
            Key::F8,
            Key::F9,
            Key::F10,
            Key::F11,
            Key::F12,
        ] {
            assert_eq!(
                encode_shortcut(key(k), normal()),
                encode_shortcut(key(k), app_cursor()),
                "{k:?}"
            );
            assert_eq!(
                encode_shortcut(shift(k), normal()),
                encode_shortcut(shift(k), app_cursor()),
                "shift+{k:?}"
            );
        }
    }

    // ---------------------------------------------------------------------
    // Synthetic editing actions
    // ---------------------------------------------------------------------

    #[test]
    fn synthetic_actions_return_none() {
        for k in [
            Key::SelectAll,
            Key::Copy,
            Key::Cut,
            Key::Undo,
            Key::Redo,
            Key::WordLeft,
            Key::WordRight,
        ] {
            assert_eq!(encode_shortcut(key(k), normal()), None, "{k:?}");
            assert_eq!(encode_shortcut(ctrl(k), normal()), None, "ctrl+{k:?}");
            assert_eq!(encode_shortcut(alt(k), normal()), None, "alt+{k:?}");
        }
    }

    // ---------------------------------------------------------------------
    // Parsed shortcuts (end-to-end through cpui's parser)
    // ---------------------------------------------------------------------

    #[test]
    fn parsed_shortcuts_encode() {
        let encode = |spec: &str| encode_shortcut(Shortcut::parse(spec).expect(spec), normal());
        assert_eq!(encode("ctrl-c"), Some(vec![0x03]));
        assert_eq!(encode("ctrl-2"), Some(vec![0x00]));
        assert_eq!(encode("alt-b"), Some(b"\x1bb".to_vec()));
        assert_eq!(encode("shift-tab"), Some(b"\x1b[Z".to_vec()));
        assert_eq!(encode("ctrl-up"), Some(b"\x1b[1;5A".to_vec()));
        assert_eq!(encode("f1"), Some(b"\x1bOP".to_vec()));
        assert_eq!(encode("f5"), Some(b"\x1b[15~".to_vec()));
        assert_eq!(encode("ctrl-alt-space"), Some(vec![0x1b, 0x00]));
        assert_eq!(encode("a"), None);
        assert_eq!(encode("space"), None);
    }

    // ---------------------------------------------------------------------
    // Paste
    // ---------------------------------------------------------------------

    #[test]
    fn paste_normal_mode_keeps_bytes() {
        assert_eq!(encode_paste("hello", normal()), b"hello".to_vec());
        assert_eq!(encode_paste("", normal()), Vec::<u8>::new());
        assert_eq!(encode_paste("a\tb", normal()), b"a\tb".to_vec());
        assert_eq!(
            encode_paste("héllo 中 😀", normal()),
            "héllo 中 😀".as_bytes().to_vec()
        );
    }

    #[test]
    fn paste_normalizes_line_endings_to_cr() {
        assert_eq!(encode_paste("a\nb", normal()), b"a\rb".to_vec());
        assert_eq!(encode_paste("a\r\nb", normal()), b"a\rb".to_vec());
        assert_eq!(encode_paste("a\r\nb\nc", normal()), b"a\rb\rc".to_vec());
        assert_eq!(encode_paste("\r\n", normal()), b"\r".to_vec());
        assert_eq!(encode_paste("\n\n", normal()), b"\r\r".to_vec());
        // A lone CR is already what terminals expect.
        assert_eq!(encode_paste("a\rb", normal()), b"a\rb".to_vec());
        // A CRLF pair is one line ending, not two.
        assert_eq!(encode_paste("a\r\nb\r\nc", normal()), b"a\rb\rc".to_vec());
        assert_eq!(encode_paste("a\rb\r\nc", normal()), b"a\rb\rc".to_vec());
    }

    #[test]
    fn paste_bracketed_wraps_in_markers() {
        let mode = TermMode::BRACKETED_PASTE;
        assert_eq!(
            encode_paste("hello", mode),
            b"\x1b[200~hello\x1b[201~".to_vec()
        );
        assert_eq!(encode_paste("", mode), b"\x1b[200~\x1b[201~".to_vec());
        assert_eq!(
            encode_paste("a\nb", mode),
            b"\x1b[200~a\rb\x1b[201~".to_vec()
        );
        assert_eq!(
            encode_paste("a\r\nb", mode),
            b"\x1b[200~a\rb\x1b[201~".to_vec()
        );
    }

    #[test]
    fn paste_bracketed_is_controlled_by_mode_flag() {
        let text = "line1\nline2";
        assert_eq!(encode_paste(text, normal()), b"line1\rline2".to_vec());
        assert_eq!(
            encode_paste(text, TermMode::APP_CURSOR),
            b"line1\rline2".to_vec(),
            "unrelated modes must not enable bracketed paste"
        );
        assert_eq!(
            encode_paste(text, TermMode::APP_CURSOR | TermMode::BRACKETED_PASTE),
            b"\x1b[200~line1\rline2\x1b[201~".to_vec()
        );
    }
}
