//! Pure terminal key sequence encoding for `session.send` / `wells send`.

use crate::error::CoreError;

/// Encodes a named special key (case-insensitive) into its terminal byte sequence.
///
/// Supported key names:
/// - Navigation / editing: `enter` (`return`), `tab`, `esc` (`escape`), `backspace` (`bs`),
///   `space`, `up`, `down`, `right`, `left`
/// - Control chords: `ctrl-a`..`ctrl-z` (`0x01`..`0x1a`), `ctrl-\` (`ctrl-backslash`, `0x1c`),
///   `ctrl-]` (`0x1d`)
pub fn encode_named_key(name: &str) -> Result<Vec<u8>, CoreError> {
    let normalized = name.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "enter" | "return" => Ok(vec![b'\r']),
        "tab" => Ok(vec![b'\t']),
        "esc" | "escape" => Ok(vec![0x1b]),
        "backspace" | "bs" => Ok(vec![0x7f]),
        "space" => Ok(vec![b' ']),
        "up" => Ok(b"\x1b[A".to_vec()),
        "down" => Ok(b"\x1b[B".to_vec()),
        "right" => Ok(b"\x1b[C".to_vec()),
        "left" => Ok(b"\x1b[D".to_vec()),
        "ctrl-\\" | "ctrl-backslash" => Ok(vec![0x1c]),
        "ctrl-]" => Ok(vec![0x1d]),
        other => {
            if let Some(ch) = other.strip_prefix("ctrl-")
                && ch.len() == 1
            {
                let byte = ch.as_bytes()[0];
                if byte.is_ascii_lowercase() {
                    return Ok(vec![byte - b'a' + 1]);
                }
            }
            Err(CoreError::InvalidKey {
                key: name.to_owned(),
            })
        }
    }
}

/// Encodes a `session.send` payload from optional UTF-8 `text`, optional trailing Enter (`\r`),
/// and a sequence of named special `keys`.
///
/// Rules:
/// - When `text` is `Some(t)`, `t` is written first, followed by `\r` when `enter` is `true`.
/// - When `text` is `None`, no implicit `\r` is appended (only the encoded `keys` are written).
/// - Each named key in `keys` is encoded via [`encode_named_key`] and appended in order.
pub fn encode_send_payload(
    text: Option<&str>,
    keys: &[String],
    enter: bool,
) -> Result<Vec<u8>, CoreError> {
    let mut payload = Vec::new();
    if let Some(t) = text {
        payload.extend_from_slice(t.as_bytes());
        if enter {
            payload.push(b'\r');
        }
    }
    for key in keys {
        payload.extend_from_slice(&encode_named_key(key)?);
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_all_supported_named_keys_case_insensitively() {
        let cases: &[(&str, &[u8])] = &[
            ("enter", b"\r"),
            ("RETURN", b"\r"),
            ("tab", b"\t"),
            ("Tab", b"\t"),
            ("esc", b"\x1b"),
            ("ESCAPE", b"\x1b"),
            ("backspace", b"\x7f"),
            ("BS", b"\x7f"),
            ("space", b" "),
            ("up", b"\x1b[A"),
            ("DOWN", b"\x1b[B"),
            ("Right", b"\x1b[C"),
            ("left", b"\x1b[D"),
            ("ctrl-a", b"\x01"),
            ("ctrl-c", b"\x03"),
            ("CTRL-C", b"\x03"),
            ("ctrl-d", b"\x04"),
            ("ctrl-l", b"\x0c"),
            ("ctrl-z", b"\x1a"),
            ("ctrl-\\", b"\x1c"),
            ("ctrl-backslash", b"\x1c"),
            ("ctrl-]", b"\x1d"),
            ("CTRL-]", b"\x1d"),
            ("  ctrl-c  ", b"\x03"),
        ];

        for &(name, expected) in cases {
            assert_eq!(
                encode_named_key(name).expect("valid key"),
                expected,
                "key={name:?}"
            );
        }

        // Verify full ctrl-a..=ctrl-z range maps to 0x01..=0x1a.
        for offset in 0..26_u8 {
            let letter = (b'a' + offset) as char;
            let key = format!("ctrl-{letter}");
            assert_eq!(encode_named_key(&key).expect("ctrl key"), vec![offset + 1]);
        }
    }

    #[test]
    fn rejects_invalid_or_unknown_key_names() {
        for invalid in [
            "",
            "   ",
            "unknown",
            "ctrl-",
            "ctrl-1",
            "ctrl-ab",
            "alt-x",
            "f13",
            "ctrl-enter",
        ] {
            let err = encode_named_key(invalid).expect_err("invalid key must be rejected");
            assert!(
                matches!(err, CoreError::InvalidKey { .. }),
                "expected InvalidKey for {invalid:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn encodes_combined_text_enter_and_keys_payloads() {
        // Text with enter
        assert_eq!(
            encode_send_payload(Some("hello"), &[], true).expect("text+enter"),
            b"hello\r"
        );

        // Text without enter (--no-enter)
        assert_eq!(
            encode_send_payload(Some("hello"), &[], false).expect("text only"),
            b"hello"
        );

        // Keys only (no implicit \r even when enter=true)
        assert_eq!(
            encode_send_payload(None, &["ctrl-c".to_owned()], true).expect("keys only"),
            b"\x03"
        );

        // Multiple keys in sequence
        assert_eq!(
            encode_send_payload(None, &["up".to_owned(), "enter".to_owned()], true)
                .expect("multiple keys"),
            b"\x1b[A\r"
        );

        // Text + enter + trailing key (matches protocol round-trip example: "y" + \r + \x03 = 3 bytes)
        assert_eq!(
            encode_send_payload(Some("y"), &["ctrl-c".to_owned()], true).expect("text+enter+key"),
            b"y\r\x03"
        );

        // Empty text with enter sends \r
        assert_eq!(
            encode_send_payload(Some(""), &[], true).expect("empty text+enter"),
            b"\r"
        );

        // Invalid key inside payload fails cleanly
        assert!(encode_send_payload(Some("ok"), &["bogus".to_owned()], true).is_err());
    }
}
