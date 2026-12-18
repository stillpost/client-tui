//! The poller: one function that pulls everything once, and a worker
//! thread that calls it on a schedule. The drafts say a client SHOULD
//! probe its homes on the profile's schedule (relay draft, "Probes"),
//! and a probe is an ordinary deposit or fetch, so the home cannot
//! tell a probe from traffic — which is exactly what a background poll
//! is.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stillpost_client::protocol::AccountId;
use stillpost_client::{Client, HttpTransport};

/// What one poll found.
#[derive(Clone, Debug)]
pub enum PollEvent {
    /// A first message from a new peer: the session now exists.
    Intro(AccountId, String),
    /// A message from a peer we know.
    Text(AccountId, String),
    /// Any other content type from a peer, already decoded to a line
    /// (a reaction, an edit, an attachment, a receipt...).
    Content(AccountId, String),
    /// A message another of this account's devices sent to a peer.
    Sent(AccountId, String),
    /// Everything went fine and there was nothing new.
    Quiet,
    /// A refusal worth showing; the poll continues next tick.
    Failed(String),
    /// A home whose canary went missing, late or backwards, or one that
    /// disclosed a seizure: shown loudly (relay draft, "Canary and
    /// seizure disclosure": "clients MUST refuse loudly and migrate").
    Home(String),
    /// A newer release than this binary (`:update` applies it).
    Update(String),
    /// Something the client says the user must be told (a pending or
    /// vetoed locator change, a lease running out, an abuse report, an
    /// empty one-time spool): shown once as a notice.
    Notice(String),
}

/// Pulls everything once: the intro mailbox for new peers, then every
/// session's mailbox. Returns what arrived, and sets `dirty` on the app
/// side through the caller.
pub fn poll_once(
    client: &Arc<Mutex<Client>>,
    relay: &str,
    second: Option<&str>,
    canary_checks: bool,
) -> Vec<PollEvent> {
    let mut out = Vec::new();
    let mut c = client.lock().expect("client lock");
    let transport = HttpTransport::new(relay);
    // The canary first, on each pinned home: a refused home is news
    // before any mail is.
    let homes: Vec<(&str, bool)> = [
        (relay, c.pinned_home_key.is_some()),
        (
            second.unwrap_or(""),
            second.is_some() && c.second_home_key.is_some(),
        ),
    ]
    .into_iter()
    .filter(|(_, pinned)| *pinned)
    .collect();
    for (url, _) in homes {
        if !canary_checks {
            // Turned off in :settings. A disclosure is still shown, since
            // it is not a freshness question.
            let t = HttpTransport::new(url);
            if let Ok(health) = c.check_home(&t) {
                if !health.disclosed.is_empty() {
                    out.push(PollEvent::Home(format!(
                        "{url} disclosed a seizure of {} mailbox(es)",
                        health.disclosed.len()
                    )));
                }
            }
            continue;
        }
        let t = HttpTransport::new(url);
        match c.check_home(&t) {
            Ok(health) if !health.disclosed.is_empty() => out.push(PollEvent::Home(format!(
                "{url} disclosed a seizure of {} mailbox(es); affected sessions rotate on next contact",
                health.disclosed.len()
            ))),
            Ok(_) => {}
            Err(stillpost_client::client::Error::Transport(e)) => {
                out.push(PollEvent::Failed(format!("canary: {e}")))
            }
            Err(e) => out.push(PollEvent::Home(format!("{url}: {e}"))),
        }
    }
    // The intro mailbox first: a new peer's first message, with the
    // session announcement inside (relay draft, "Intro mailbox").
    match c.receive_intro(&transport) {
        Ok(pairs) => {
            for (peer, text) in pairs {
                out.push(PollEvent::Intro(peer, text));
            }
        }
        // A record not built yet is not a home failure (:code builds
        // one); anything else is.
        Err(e) if e.to_string().contains("no locator record") => {}
        Err(e) => out.push(PollEvent::Failed(format!("intro: {e}"))),
    }
    // Every session's mailbox, on both homes (relay draft, "Homes, two
    // of them": a home failure costs latency, not messages).
    // One entry per account; receive_from covers each of its devices.
    let peers: Vec<AccountId> = c.peer_accounts();
    for peer in peers {
        let dev = match c.device_capability() {
            Ok(d) => d,
            Err(e) => {
                out.push(PollEvent::Failed(format!("capability: {e}")));
                continue;
            }
        };
        let before = c.messages.len();
        match c.receive_from(&peer, &transport, &dev) {
            Ok(texts) => {
                for text in texts {
                    out.push(PollEvent::Text(peer, text));
                }
                // Everything else that arrived is shown too, decoded:
                // one line per content type.
                for m in c.messages[before..].iter() {
                    if m.direction == "in" && m.content_type != 1 {
                        out.push(PollEvent::Content(peer, crate::show::describe(m)));
                    }
                }
            }
            Err(e) => out.push(PollEvent::Failed(format!("fetch: {e}"))),
        }
        if let Some(url2) = second {
            let t2 = HttpTransport::new(url2);
            if let Ok(dev2) = c.device_capability() {
                if let Ok(texts) = c.receive_from(&peer, &t2, &dev2) {
                    for text in texts {
                        out.push(PollEvent::Text(peer, text));
                    }
                }
            }
        }
    }
    // What this account's other devices sent arrives as transcripts on
    // the own-account sessions, read above with the other peers.
    for (peer, text) in c.synced_sent.drain(..) {
        out.push(PollEvent::Sent(peer, text));
    }
    // History transferred from another of this account's devices.
    for (peer, text) in c.synced_received.drain(..) {
        out.push(PollEvent::Text(peer, text));
    }
    // Equivocation evidence breaks a home for good (relay draft,
    // "Divergence receipts"; locator draft, "Split views").
    if !c.broken_homes.is_empty() {
        out.push(PollEvent::Home(
            "a home signed two receipts that disagree: its key is broken; replace the home".into(),
        ));
    }
    if !c.refused_logs.is_empty() {
        out.push(PollEvent::Home(
            "a home's transparency log showed two views: refused; replace the home".into(),
        ));
    }
    for n in c.notices.drain(..) {
        out.push(PollEvent::Notice(n));
    }
    if out.is_empty() {
        out.push(PollEvent::Quiet);
    }
    out
}

/// The account's upkeep, run every few minutes with the probe:
///
/// - the rekey timer (core draft, "Healing triggers": a session past its
///   day limit is rekeyed even when nothing is sent);
/// - the one-time spool, refilled when half used (core draft, "One-time
///   prekey spool");
/// - the account's own record, checked for a staged change this device
///   did not make, which is vetoed (locator draft, "Staged updates");
/// - log heads gossiped to contacts on the same log (locator draft,
///   "In-band gossip");
/// - this device's lease, warned about a week ahead (devices draft);
/// - the sync blob, pulled and pushed (devices draft, "Sync blob").
///
/// Record changes here are device-signed: the poller holds no root key.
pub fn upkeep_once(client: &Arc<Mutex<Client>>, relay: &str) -> Vec<PollEvent> {
    let mut out = Vec::new();
    let mut c = client.lock().expect("client lock");
    let t = HttpTransport::new(relay);
    if let Err(e) = c.heal_due(&t) {
        out.push(PollEvent::Failed(format!("rekey: {e}")));
    }
    if c.spool_low() {
        if let Err(e) = c.refill_spool(None, &t) {
            out.push(PollEvent::Failed(format!("spool: {e}")));
        }
    }
    if let Some(w) = c.spool_warning() {
        out.push(PollEvent::Notice(w));
    }
    match c.check_own_record(None, &t) {
        Ok(Some(line)) => out.push(PollEvent::Notice(line)),
        Ok(None) => {}
        // No record at that home yet is the normal state of a fresh
        // account, not a failure to report every few minutes.
        Err(e)
            if {
                let text = e.to_string();
                text.contains("not_found") || text.contains("not found")
            } => {}
        Err(e) => out.push(PollEvent::Failed(format!("own record: {e}"))),
    }
    let _ = c.gossip_heads(&t);
    if let Some(w) = c.lease_warning() {
        out.push(PollEvent::Notice(w));
    }
    if let Err(e) = c.pull_sync() {
        out.push(PollEvent::Failed(format!("sync: {e}")));
    }
    let _ = c.push_sync();
    // This interface has no call engine: every call offer gets its
    // obligatory reply, a hangup (calls draft, "Signalling").
    let declined = c.decline_pending_calls(&t);
    if declined > 0 {
        out.push(PollEvent::Notice(format!(
            "declined {declined} call(s): this client does not do calls"
        )));
    }
    for n in c.notices.drain(..) {
        out.push(PollEvent::Notice(n));
    }
    out
}

/// The background worker: sleeps, polls, tells the UI. `wake` makes
/// the next poll immediate (the manual-refresh key sets it).
/// Probes a pinned home (relay draft, "Probes"): a broken expectation
/// is a loud `Home` event, an unreachable home a quiet failure.
pub fn probe_once(client: &Arc<Mutex<Client>>, relay: &str) -> Vec<PollEvent> {
    let mut out = Vec::new();
    let mut c = client.lock().expect("client lock");
    // The probe's log check runs against the first home's pin, so the
    // first home is the one probed.
    match c.probe(&HttpTransport::new(relay)) {
        Ok(report) => {
            for v in report.violations {
                out.push(PollEvent::Home(format!("{relay}: probe: {v}")));
            }
        }
        Err(e) => out.push(PollEvent::Failed(format!("probe: {e}"))),
    }
    out
}

/// Polls between probes: at the default 10 seconds, a probe every five
/// minutes, so probes stay a small share of the traffic they hide in.
pub const POLLS_PER_PROBE: u64 = 30;

/// A LoRa link as the TUI holds it (LoRa draft): the radio, the link
/// configuration agreed out of band, the duty-cycle tracker and the
/// fragment reassembler.
pub struct LoraState {
    pub radio: Box<dyn stillpost_client::lora::LoraRadio + Send>,
    pub link: stillpost_client::lora::LoraLink,
    pub duty: stillpost_client::lora::DutyCycle,
    pub reassembler: stillpost_client::lora::LoraReassembler,
}

/// Takes what the radio heard: completed envelopes addressed to this
/// device, as text events.
pub fn lora_once(client: &Arc<Mutex<Client>>, lora: &Arc<Mutex<LoraState>>) -> Vec<PollEvent> {
    let mut l = lora.lock().expect("lora lock");
    let mut c = client.lock().expect("client lock");
    let LoraState {
        radio, reassembler, ..
    } = &mut *l;
    match c.lora_receive(reassembler, radio.as_mut()) {
        Ok(got) => got
            .into_iter()
            .filter_map(|(peer, text)| {
                let id = crate::codes::peer_id(&peer)?;
                Some(PollEvent::Text(id, text))
            })
            .collect(),
        Err(e) => vec![PollEvent::Failed(format!("lora: {e}"))],
    }
}

/// Takes what came over BLE: refreshes the advertisement hints from the
/// BLE secrets held, then reads the linked peer's link.
pub fn ble_once(
    client: &Arc<Mutex<Client>>,
    ble: &Arc<Mutex<Option<stillpost_client::ble_os::BtleplugRadio>>>,
) -> Vec<PollEvent> {
    let mut b = ble.lock().expect("ble lock");
    let Some(radio) = b.as_mut() else {
        return Vec::new();
    };
    let mut c = client.lock().expect("client lock");
    // The rotating hints of every contact whose secret is held.
    let accounts: Vec<String> = c.peer_ble_secrets.keys().cloned().collect();
    let mut hints = std::collections::BTreeMap::new();
    for account in accounts {
        if let Some(w) = c.ble_hint_windows(&account) {
            hints.insert(account, w.to_vec());
        }
    }
    radio.set_hints(hints);
    let Some(account) = radio.linked_account_hex() else {
        return Vec::new();
    };
    // The link is with one device; the routing is by mailbox token, so a
    // placeholder device id serves for the bookkeeping.
    let Some(id) = crate::codes::peer_id(&account) else {
        return Vec::new();
    };
    let peer = stillpost_client::PeerDevice::new(id, [0u8; 16]);
    match c.ble_receive(&peer, radio) {
        Ok(got) => got
            .into_iter()
            .filter_map(|(p, text)| crate::codes::peer_id(&p).map(|id| PollEvent::Text(id, text)))
            .collect(),
        Err(e) => vec![PollEvent::Failed(format!("ble: {e}"))],
    }
}

pub fn spawn(
    client: Arc<Mutex<Client>>,
    seconds: u64,
    wake: Arc<AtomicBool>,
    tx: std::sync::mpsc::Sender<(u64, Vec<PollEvent>)>,
    lora: Option<Arc<Mutex<LoraState>>>,
    settings: Arc<Mutex<crate::settings::Settings>>,
    generation: Arc<std::sync::atomic::AtomicU64>,
    ble: Option<Arc<Mutex<Option<stillpost_client::ble_os::BtleplugRadio>>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut round: u64 = 0;
        loop {
            // The account's homes as they are now: the user adds and
            // removes them while the poller runs. No home, no traffic.
            let homes: Vec<String> = client.lock().expect("client lock").homes().to_vec();
            if let Some(relay) = homes.first() {
                // Tag the batch with the account it was polled for.
                let tag = generation.load(Ordering::Relaxed);
                let canary_checks = settings.lock().expect("settings lock").canary_checks;
                let mut events = poll_once(
                    &client,
                    relay,
                    homes.get(1).map(String::as_str),
                    canary_checks,
                );
                if round % POLLS_PER_PROBE == 0 {
                    events.extend(probe_once(&client, relay));
                    events.extend(upkeep_once(&client, relay));
                }
                round += 1;
                let _ = tx.send((tag, events));
            }
            let tick = Duration::from_secs(seconds.max(1));
            let step = Duration::from_millis(200);
            let mut waited = Duration::ZERO;
            while waited < tick {
                if wake.swap(false, Ordering::Relaxed) {
                    break;
                }
                // The radio is drained often, so the modem's buffer
                // never backs up.
                if let Some(b) = &ble {
                    let events = ble_once(&client, b);
                    if !events.is_empty() {
                        let tag = generation.load(Ordering::Relaxed);
                        let _ = tx.send((tag, events));
                    }
                }
                if let Some(l) = &lora {
                    let events = lora_once(&client, l);
                    if !events.is_empty() {
                        // Radio events are about this account's link
                        // only; tagged like the poll batch.
                        let tag = generation.load(Ordering::Relaxed);
                        let _ = tx.send((tag, events));
                    }
                }
                std::thread::sleep(step);
                waited += step;
            }
        }
    })
}
