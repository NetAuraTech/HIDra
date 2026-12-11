//! Argument parsing for the Config store's edit surfaces (ticket #20).
//!
//! The CLI (`hidra mapping set`, `hidra button set`, `hidra macro add`) and
//! the Core's D-Bus edit methods ([`crate::db`]) accept the same user-supplied
//! strings: a key is a decimal evdev code or a well-known name, an action is
//! `key <k>` / `click <b>` / `macro <id>` / `none`, and a Macro's steps are
//! `press|release:<code>[@<delay-ms>]` comma-separated. The parsers live here
//! so the two surfaces cannot drift — one grammar, one code table.

use crate::config::{MacroAction, MacroActionKind, MappingAction};

/// Parse a key argument: a decimal evdev code (`30`) or a well-known name
/// (`KEY_A`, `A`, `BTN_LEFT`). The evdev code space is what the Mapping
/// engine and the uinput reinjection speak.
///
/// The CLI's wire-format authority: it accepts decimal codes for the WHOLE
/// evdev space, plus this small well-known-name shortcut set. The frontend's
/// action / key catalog (`crates/hidra-app/frontend/app.js`, `KEY_CODES` /
/// `MOUSE_BUTTONS`) is the richer display superset (A–Z, 0–9, F1–F12,
/// modifiers, navigation, symbols) — dropdown values are decimal codes, so
/// whatever the UI can pick parses here unchanged. Keep the two from
/// drifting: extend the frontend catalog first, then this name set if the
/// CLI should learn the same shortcut (ticket #47).
pub fn parse_key(arg: &str) -> anyhow::Result<u16> {
    if let Ok(code) = arg.parse::<u16>() {
        return Ok(code);
    }
    let name = arg.to_ascii_uppercase();
    let name = name.strip_prefix("KEY_").unwrap_or(&name);
    let code = match name {
        "A" => 30,
        "B" => 48,
        "C" => 46,
        "ENTER" => 28,
        "ESC" | "ESCAPE" => 1,
        "SPACE" => 57,
        "TAB" => 15,
        "SUPER" | "LEFTMETA" | "META" => 125,
        "LCTRL" | "LEFTCTRL" => 29,
        "LALT" | "LEFTALT" => 56,
        "GRAVE" => 41,
        "MINUS" => 12,
        "EQUAL" => 13,
        other => {
            // BTN_LEFT-style names: strip the BTN_ prefix and look the raw
            // code up in the small well-known table.
            let bare = other.strip_prefix("BTN_").unwrap_or(other);
            match bare {
                "LEFT" => 272,
                "RIGHT" => 273,
                "MIDDLE" => 274,
                _ => anyhow::bail!(
                    "unknown key {arg:?} (use a decimal evdev code or a name like A, KEY_A, BTN_LEFT)"
                ),
            }
        }
    };
    Ok(code)
}

/// Parse a Mapping action argument: `key <k>`, `click <b>`, `macro <id>`, or
/// `none`.
pub fn parse_action(arg: &str) -> anyhow::Result<MappingAction> {
    let (kind, rest) = arg
        .split_once(' ')
        .map(|(k, r)| (k, r.trim()))
        .unwrap_or((arg, ""));
    match kind.to_ascii_lowercase().as_str() {
        "key" => {
            let code = parse_key(rest)?;
            Ok(MappingAction::Key { code })
        }
        "click" => {
            let button = parse_key(rest)?;
            Ok(MappingAction::Click { button })
        }
        "macro" => {
            if rest.is_empty() {
                anyhow::bail!("usage: mapping set <key> macro <macro-id>");
            }
            Ok(MappingAction::Macro {
                id: rest.to_string(),
            })
        }
        "none" => Ok(MappingAction::None),
        other => anyhow::bail!(
            "unknown action {other:?} (use `key <k>`, `click <b>`, `macro <id>`, or `none`)"
        ),
    }
}

/// Render a [`MappingAction`] for the CLI listing.
pub fn format_action(action: &MappingAction) -> String {
    match action {
        MappingAction::Key { code } => format!("key {code}"),
        MappingAction::Click { button } => format!("click {button}"),
        MappingAction::Macro { id } => format!("macro {id}"),
        MappingAction::None => "none".into(),
    }
}

/// Parse a Macro's steps string (`press:30,release:30@80,…`) into actions.
pub fn parse_macro_steps(steps: &str) -> anyhow::Result<Vec<MacroAction>> {
    steps
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|step| {
            let (kind, rest) = step.split_once(':').ok_or_else(|| {
                anyhow::anyhow!("bad step {step:?} (use `press|release:<code>[@<delay-ms>]`)")
            })?;
            let kind = match kind.to_ascii_lowercase().as_str() {
                "press" => MacroActionKind::Press,
                "release" => MacroActionKind::Release,
                other => anyhow::bail!("bad step kind {other:?} (use `press` or `release`)"),
            };
            let (code_part, delay_part) = match rest.split_once('@') {
                Some((c, d)) => (c, Some(d)),
                None => (rest, None),
            };
            let code = parse_key(code_part)?;
            let delay_ms = match delay_part {
                Some(d) => d
                    .parse::<u32>()
                    .map_err(|_| anyhow::anyhow!("bad delay {d:?} in step {step:?}"))?,
                None => 0,
            };
            Ok(MacroAction {
                kind,
                code,
                delay_ms,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_key_accepts_codes_and_names() {
        assert_eq!(parse_key("30").unwrap(), 30);
        assert_eq!(parse_key("A").unwrap(), 30);
        assert_eq!(parse_key("KEY_A").unwrap(), 30);
        assert_eq!(parse_key("btn_left").unwrap(), 272);
        assert!(parse_key("nope").is_err());
    }

    #[test]
    fn parse_action_covers_the_four_kinds() {
        assert_eq!(
            parse_action("key 30").unwrap(),
            MappingAction::Key { code: 30 }
        );
        assert_eq!(
            parse_action("click 275").unwrap(),
            MappingAction::Click { button: 275 }
        );
        assert_eq!(
            parse_action("macro spam").unwrap(),
            MappingAction::Macro { id: "spam".into() }
        );
        assert_eq!(parse_action("none").unwrap(), MappingAction::None);
        assert!(parse_action("key").is_err()); // a key needs its code
        assert!(parse_action("nope 1").is_err());
    }

    #[test]
    fn parse_macro_steps_reads_kind_code_and_delay() {
        let actions = parse_macro_steps("press:30,release:30@80").unwrap();
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0].kind, MacroActionKind::Press);
        assert_eq!(actions[0].code, 30);
        assert_eq!(actions[0].delay_ms, 0);
        assert_eq!(actions[1].delay_ms, 80);
        assert!(parse_macro_steps("hold:30").is_err());
    }

    #[test]
    fn format_action_round_trips_through_parse() {
        for action in [
            MappingAction::Key { code: 30 },
            MappingAction::Click { button: 275 },
            MappingAction::Macro { id: "spam".into() },
            MappingAction::None,
        ] {
            let rendered = format_action(&action);
            assert_eq!(parse_action(&rendered).unwrap(), action);
        }
    }
}
