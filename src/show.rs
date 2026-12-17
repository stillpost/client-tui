//! How each content type reads in the log (content draft, "Content
//! types"): one human line per message, decoded with the schema of its
//! type, so nothing arrives as raw hex.
//!
//! Internal control items (an epoch announcement, a sync-key rotation, a
//! bearer secret) are named plainly: they are part of how the account
//! works, not conversation.

use stillpost_client::client::StoredMessage;
use stillpost_client::protocol as pamp;
use stillpost_client::protocol::cbor::{MapReader, decode};

/// Decodes a payload and parses it with a type's `from_value`.
fn parse<T>(
    payload: &[u8],
    from: impl FnOnce(&pamp::cbor::Value) -> Result<T, pamp::Error>,
) -> Option<T> {
    from(&decode(payload).ok()?).ok()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn human(n: u64) -> String {
    match n {
        0..=999 => format!("{n} B"),
        1000..=999_999 => format!("{:.1} KB", n as f64 / 1000.0),
        1_000_000..=999_999_999 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.1} GB", n as f64 / 1e9),
    }
}

/// One line for a stored message of any content type.
pub fn describe(m: &StoredMessage) -> String {
    let p = m.payload();
    let t = m.content_type;
    let parent = if m.parent_id == 0 {
        String::new()
    } else {
        format!(" to #{}", m.parent_id)
    };
    let described: Option<String> = match t {
        2 => parse(&p, pamp::Attachment::from_value).map(|a| {
            format!(
                "attachment: {} ({}){}",
                a.mime,
                human(a.size),
                if a.chunks.is_empty() {
                    String::new()
                } else {
                    format!(", {} chunk(s)", a.chunks.len())
                }
            )
        }),
        3 => text_field(&p, 1).map(|e| format!("reaction: {e}{parent}")),
        5 => Some(format!("edited{parent}: {}", text(&p))),
        6 => Some(format!("withdrew a message{parent}")),
        7 => parse(&p, pamp::Poll::from_value).map(|poll| {
            format!(
                "poll: {} [{}]{}",
                poll.question,
                poll.options.join(" / "),
                if poll.closes_at == 0 {
                    String::new()
                } else {
                    format!(" (closes at {})", poll.closes_at)
                }
            )
        }),
        8 => uint_field(&p, 1).map(|i| format!("vote: option {i}{parent}")),
        9 => parse(&p, pamp::Sticker::from_value)
            .map(|s| format!("sticker: pack {} #{}", s.pack, s.index)),
        10 => parse(&p, pamp::ViewOnce::from_value).map(|v| {
            format!(
                "view-once message (type {}, {} views)",
                v.wrapped_type, v.view_count
            )
        }),
        12 => parse(&p, pamp::Receipt::from_value).map(|r| {
            format!(
                "receipt: {}{parent}",
                if r.kind == 1 { "read" } else { "delivered" }
            )
        }),
        13 => parse(&p, pamp::Typing::from_value).map(|ty| {
            if ty.typing {
                "typing..."
            } else {
                "stopped typing"
            }
            .to_string()
        }),
        14 => parse(&p, pamp::ReadState::from_value).map(|r| format!("read up to #{}", r.counter)),
        15 => parse(&p, pamp::CallControl::from_value).map(|c| {
            let what = match c.action {
                0 => "call offer".to_string(),
                1 => "call answered".to_string(),
                2 => "call: ICE candidates".to_string(),
                _ => "call ended".to_string(),
            };
            what
        }),
        16 => Some(format!("channel post ({} B)", p.len())),
        17 => uint_field(&p, 1).map(|size| format!("log head: tree of {size} entries")),
        18 => Some("sender epoch key (room control)".into()),
        19 => Some("abuse report (for one of your messages)".into()),
        20 => Some("mailbox epoch announcement".into()),
        21 => Some("room welcome".into()),
        22 => Some("sent transcript".into()),
        23 => Some("sync-key rotation".into()),
        24 => parse(&p, pamp::Revocation::from_value).map(|r| {
            format!(
                "device revocation: {}{}",
                match r.flavour {
                    pamp::identity::revocation_flavour::COMPROMISED => "compromised",
                    _ => "retired",
                },
                if r.remote_wipe {
                    " (wipe requested)"
                } else {
                    ""
                }
            )
        }),
        25 => Some("BLE secret shared".into()),
        _ => None,
    };
    match (t, described) {
        (1, _) => text(&p),
        (4, _) => format!("reply{parent}: {}", text(&p)),
        (_, Some(line)) => line,
        (other, None) => format!("content type {other} ({} B)", p.len()),
    }
}

/// Reads a text field of a CBOR map payload.
fn text_field(payload: &[u8], key: u64) -> Option<String> {
    let v = decode(payload).ok()?;
    let mut r = MapReader::new(&v, "content").ok()?;
    r.text(key).ok().map(str::to_string)
}

/// Reads an unsigned field of a CBOR map payload.
fn uint_field(payload: &[u8], key: u64) -> Option<u64> {
    let v = decode(payload).ok()?;
    let mut r = MapReader::new(&v, "content").ok()?;
    r.uint(key).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(t: u64, payload: Vec<u8>) -> StoredMessage {
        use stillpost_client::client::hex_encode;
        StoredMessage {
            peer: "00".repeat(48),
            direction: "in".into(),
            content_type: t,
            payload_hex: hex_encode(&payload),
            at: 0,
            parent_id: 0,
            envelope_hash: String::new(),
        }
    }

    #[test]
    fn every_type_reads_as_a_line() {
        use pamp::cbor::Value;
        use pamp::cbor::encode;
        assert_eq!(describe(&msg(1, b"hello".to_vec())), "hello");
        let mut m = msg(4, b"yes".to_vec());
        m.parent_id = 7;
        assert_eq!(describe(&m), "reply to #7: yes");
        assert_eq!(describe(&msg(5, b"fixed".to_vec())), "edited: fixed");
        assert_eq!(describe(&msg(6, Vec::new())), "withdrew a message");
        assert_eq!(
            describe(&msg(
                3,
                encode(&Value::Map(vec![(
                    Value::Uint(1),
                    Value::Text("👍".into())
                )]))
                .unwrap()
            )),
            "reaction: 👍"
        );
        let sticker = pamp::Sticker { pack: 2, index: 9 };
        assert_eq!(
            describe(&msg(9, encode(&sticker.to_value()).unwrap())),
            "sticker: pack 2 #9"
        );
        let poll = pamp::Poll {
            question: "Lunch?".into(),
            options: vec!["here".into(), "out".into()],
            anonymous: false,
            closes_at: 0,
        };
        assert!(
            describe(&msg(7, encode(&poll.to_value()).unwrap()))
                .starts_with("poll: Lunch? [here / out]")
        );
        assert!(
            describe(&msg(
                12,
                encode(&pamp::Receipt { kind: 1 }.to_value()).unwrap()
            ))
            .contains("read")
        );
        // An unknown type still shows something honest.
        assert_eq!(describe(&msg(99, vec![1, 2])), "content type 99 (2 B)");
    }
}
