//! Contact codes in and out of the terminal: parsing a pasted code, and
//! drawing this account's code as Stillcode art (the renderer the
//! `stillcode` crate grew for exactly this).
//!
//! A contact code is 64 bytes: token (32) || salt (16) || intro secret
//! (16), the fixed layout of `pamp::ContactCode`. In the terminal it is
//! pasted as 128 hex characters; the TUI also accepts it with
//! whitespace, `0x`, or a `stillpost://` prefix. There is no PAMP
//! Stillcode kind for a contact code, so the art draws it as kind 3
//! (raw bytes, display only) on layout v2, which is what the Stillcode
//! spec calls an identity chip: a peer photographs the art, decodes
//! the bytes, and pastes them as the same hex.

use stillcode::Version as StillVersion;
use stillcode::render::rasterize;
use stillcode::{KIND_FINGERPRINT, encode_for};
use stillpost_client::protocol::ContactCode;

/// A 48-byte account id from its hex form.
pub fn peer_id(hex: &str) -> Option<[u8; 48]> {
    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() != 96 {
        return None;
    }
    let mut id = [0u8; 48];
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(&clean[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(id)
}

/// Parses a pasted contact code: 128 hex characters, with `0x`,
/// whitespace or a `stillpost://pair?...` wrapper tolerated.
pub fn parse_contact_code(paste: &str) -> Option<ContactCode> {
    let cleaned: String = if let Some(rest) = paste.trim().strip_prefix("stillpost://pair?code=") {
        // The link form carries dash-separated groups.
        rest.chars().filter(|c| c.is_ascii_hexdigit()).collect()
    } else {
        let no_prefix = paste.trim().strip_prefix("0x").unwrap_or(paste.trim());
        no_prefix
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect()
    };
    if cleaned.len() != 128 {
        return None;
    }
    let mut bytes = [0u8; 64];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&cleaned[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(ContactCode::from_bytes(&bytes))
}

/// This account's contact code as half-block art (Stillcode layout v2,
/// kind 3: the raw 64 code bytes, display only). Layout v2 because the
/// code is 64 bytes and v1 tops out at 36.
pub fn contact_code_art(code: &ContactCode, px_per_r: usize) -> String {
    let rows =
        encode_for(StillVersion::V2, KIND_FINGERPRINT, &code.to_bytes()).expect("64 bytes fit v2");
    rasterize(StillVersion::V2, &rows, px_per_r).half_blocks()
}

/// The same code as plain hex, 128 characters, for copying.
pub fn contact_code_hex(code: &ContactCode) -> String {
    code.to_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_round_trips_through_the_paste_forms() {
        let code = ContactCode {
            token: [0x11; 32],
            salt: [0x22; 16],
            intro_secret: [0x33; 16],
        };
        let hex = contact_code_hex(&code);
        assert_eq!(hex.len(), 128);
        assert_eq!(parse_contact_code(&hex), Some(code.clone()));
        // Whitespace and 0x tolerated.
        let spaced: String = hex
            .as_bytes()
            .chunks(16)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(parse_contact_code(&spaced), Some(code.clone()));
        assert_eq!(parse_contact_code(&format!("0x{hex}")), Some(code.clone()));
        // The link form carries the same bytes dash-separated; only
        // hex digits survive the filter, so it parses as well.
        assert_eq!(
            parse_contact_code(&format!("stillpost://pair?code={hex}")),
            Some(code.clone())
        );
        assert!(parse_contact_code("1234").is_none(), "too short is refused");
    }

    #[test]
    fn the_art_is_terminal_text() {
        let code = ContactCode {
            token: [0x11; 32],
            salt: [0x22; 16],
            intro_secret: [0x33; 16],
        };
        let art = contact_code_art(&code, 26);
        assert!(art.contains('█') || art.contains('▀') || art.contains('▄'));
        assert!(art.lines().count() > 20);
        // And the drawn art decodes back to the same code bytes, which
        // is the point of showing it: a peer photographs the terminal.
        let rows = encode_for(StillVersion::V2, KIND_FINGERPRINT, &code.to_bytes()).unwrap();
        let raster = rasterize(StillVersion::V2, &rows, 150);
        let gray = raster.gray();
        let d = stillcode::decode(raster.size(), raster.size(), &gray).expect("the art reads");
        assert_eq!(d.kind, KIND_FINGERPRINT);
        assert_eq!(d.payload, code.to_bytes());
    }
}
