//! An account's homes, managed the way SPT clients manage relays: the
//! user types an address, the client looks the home up and shows its
//! fingerprint, and the user trusts it before anything is sent there.
//! An account starts with no homes and is told so; nothing is assumed.
//!
//! What changed from SPT is underneath: a PAMP account is not created
//! on a relay, it lists its homes in its own signed locator record, so
//! trusting a home here means adding it to that list and re-publishing
//! the record (which needs the root authority, held only in a session
//! that began with `--new` or `--recover`).

use sha2::{Digest, Sha512};
use stillpost_client::transport::Transport;
use stillpost_client::{Client, HttpTransport, RootAuthority};

/// The address as typed, made into a base URL: `https://` unless the
/// host is local (as the SPT web client's `normalizeUrl` does), no
/// trailing slash.
pub fn normalize(input: &str) -> Option<String> {
    let s = input.trim().trim_end_matches('/');
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
    }
    if s.starts_with("https://") || s.starts_with("http://") {
        return Some(s.to_string());
    }
    let host = s.split(['/', ':']).next().unwrap_or("");
    let local = host == "localhost" || host.starts_with("127.") || host == "[::1]";
    Some(format!("{}{s}", if local { "http://" } else { "https://" }))
}

/// The home id: SHA-512 over the home key, cut to 32 bytes.
pub fn home_id(key: &[u8]) -> [u8; 32] {
    let mut id = [0u8; 32];
    id.copy_from_slice(&Sha512::digest(key)[..32]);
    id
}

/// The fingerprint shown before trust: the first 16 bytes of the home
/// id, in groups of four hex digits.
pub fn fingerprint(key: &[u8]) -> String {
    home_id(key)[..16]
        .chunks(2)
        .map(|c| format!("{:02x}{:02x}", c[0], c[1]))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A home looked up and not yet trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub url: String,
    pub key: Vec<u8>,
}

/// Looks a home up: its key, and the refusals SPT makes before trust (a
/// home already added; a home whose key changed since it was trusted).
pub fn lookup(client: &Client, input: &str) -> Result<Found, String> {
    let url = normalize(input).ok_or("that is not an address")?;
    if client.homes().iter().any(|h| *h == url) {
        return Err(format!("{url} is already one of this account's homes"));
    }
    let key = HttpTransport::new(&url)
        .home_key()
        .map_err(|e| format!("{url} did not answer as a PAMP home: {e}"))?;
    Ok(Found { url, key })
}

/// Whether this account is already registered at a home: its log
/// holds this account's record and the record names the home. A home
/// that does not know the account answers `not_found`, which is "no".
pub fn registered_at(client: &Client, found: &Found) -> bool {
    let Ok(account) = client.account_id() else {
        return false;
    };
    let req = stillpost_client::protocol::LocatorGetRequest {
        label: stillpost_client::protocol::kt_label(&account),
        include_proof: false,
        known_size: None,
    };
    let id = home_id(&found.key);
    HttpTransport::new(&found.url)
        .locator_get(&req)
        .map(|r| r.record.account_id == account && r.record.homes.iter().any(|h| h.home_id == id))
        .unwrap_or(false)
}

/// Trusts a looked-up home: adds it to the account's list and pins its
/// key if it takes the first or second place.
pub fn trust(client: &mut Client, found: &Found) -> Result<usize, String> {
    client.add_home(&found.url).map_err(|e| e.to_string())?;
    let place = client
        .homes()
        .iter()
        .position(|h| *h == found.url)
        .unwrap_or(0);
    let hex: String = found.key.iter().map(|b| format!("{b:02x}")).collect();
    match place {
        0 => client.pinned_home_key = Some(hex),
        1 => client.second_home_key = Some(hex),
        _ => {}
    }
    client.save().map_err(|e| e.to_string())?;
    Ok(place)
}

/// Re-publishes the locator record over the account's homes (every one
/// of them, in order), keeping each home's intro mailbox token where the
/// current record has one and drawing a fresh one otherwise, then
/// registers the intro mailbox and publishes at the first two homes.
pub fn publish(client: &mut Client, authority: Option<&RootAuthority>) -> Result<usize, String> {
    let homes = client.homes().to_vec();
    if homes.is_empty() {
        return Err("this account has no homes; add one with :home add ADDRESS".into());
    }
    let current = client.my_locator_record().ok();
    let mut entries = Vec::new();
    for url in &homes {
        let key = HttpTransport::new(url)
            .home_key()
            .map_err(|e| format!("{url}: {e}"))?;
        let id = home_id(&key);
        let token = current
            .as_ref()
            .and_then(|r| r.homes.iter().find(|h| h.home_id == id))
            .map(|h| h.intro_mailbox_token)
            .unwrap_or_else(|| {
                let mut t = [0u8; 32];
                getrandom::fill(&mut t).expect("randomness");
                t
            });
        entries.push(stillpost_client::protocol::HomeEntry {
            url: url.clone(),
            home_id: id,
            bearer_profile: 1,
            turn_url: String::new(),
            intro_mailbox_token: token,
        });
    }
    // The home refuses a version it has already seen (version_stale):
    // another device may have published since this store last looked, so
    // the log's latest version counts too.
    let mut version = current.map(|r| r.version + 1).unwrap_or(1);
    // The home refuses a version not above every one it has seen, a
    // staged record's included; a lookup records the highest.
    if client.lookup_own(&HttpTransport::new(&homes[0])).is_ok() {
        if let Some(seen) = client.latest_own_version() {
            version = version.max(seen + 1);
        }
    }
    // Root-signed when the phrase is held, device-signed otherwise (the
    // record then carries the roster chain).
    match authority {
        Some(a) => client.locator_with_homes(a, version, entries),
        None => client.locator_by_device(version, entries),
    }
    .map_err(|e| e.to_string())?;
    let first = HttpTransport::new(&homes[0]);
    client
        .register_intro_mailbox(&first)
        .map_err(|e| format!("intro mailbox: {e}"))?;
    let published = client
        .publish_locator(&first)
        .map_err(|e| format!("publish: {e}"))?;
    Ok(published.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_normalize_like_spt() {
        assert_eq!(
            normalize("relay.example.org").unwrap(),
            "https://relay.example.org"
        );
        assert_eq!(
            normalize("relay.example.org/").unwrap(),
            "https://relay.example.org"
        );
        assert_eq!(
            normalize("localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(normalize("127.0.0.1:9").unwrap(), "http://127.0.0.1:9");
        assert_eq!(normalize("https://a.example").unwrap(), "https://a.example");
        assert!(normalize("  ").is_none());
        assert!(normalize("a b").is_none());
    }

    #[test]
    fn fingerprints_are_grouped() {
        let f = fingerprint(b"key");
        assert_eq!(f.len(), 8 * 4 + 7);
        assert_eq!(f.split(' ').count(), 8);
    }
}
