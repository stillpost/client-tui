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
}

/// Pulls everything once: the intro mailbox for new peers, then every
/// session's mailbox. Returns what arrived, and sets `dirty` on the app
/// side through the caller.
pub fn poll_once(client: &Arc<Mutex<Client>>, relay: &str, second: Option<&str>) -> Vec<PollEvent> {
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
        match c.receive_from(&peer, &transport, &dev) {
            Ok(texts) => {
                for text in texts {
                    out.push(PollEvent::Text(peer, text));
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
    if out.is_empty() {
        out.push(PollEvent::Quiet);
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

pub fn spawn(
    client: Arc<Mutex<Client>>,
    seconds: u64,
    wake: Arc<AtomicBool>,
    tx: std::sync::mpsc::Sender<Vec<PollEvent>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut round: u64 = 0;
        loop {
            // The account's homes as they are now: the user adds and
            // removes them while the poller runs. No home, no traffic.
            let homes: Vec<String> = client.lock().expect("client lock").homes().to_vec();
            if let Some(relay) = homes.first() {
                let mut events = poll_once(&client, relay, homes.get(1).map(String::as_str));
                if round % POLLS_PER_PROBE == 0 {
                    events.extend(probe_once(&client, relay));
                }
                round += 1;
                let _ = tx.send(events);
            }
            let tick = Duration::from_secs(seconds.max(1));
            let step = Duration::from_millis(200);
            let mut waited = Duration::ZERO;
            while waited < tick {
                if wake.swap(false, Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(step);
                waited += step;
            }
        }
    })
}
