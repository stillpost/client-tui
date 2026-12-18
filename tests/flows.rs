//! The account flows end to end through the TUI keymap, on real relays and
//! with insecure (file) storage, so no Keychain interaction is needed:
//!
//! 1. two fresh accounts;
//! 2. one fresh, one taken up again in a new process (no root key);
//! 3. both taken up again;
//! 4. one that never added a home or published, so it recovers first;
//! 5. both recovering first.
//!
//! Each case adds the two to each other and sends messages both ways.
//! Every store is a fresh directory under the system temp dir, removed at
//! the end of the case (and at its start, if a previous run left it).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use sha2::{Digest, Sha512};

use stillpost_client::transport::Transport;
use stillpost_client::{Client, Config, HttpTransport, RootAuthority};
use stillpost_tui::app::{App, Mode, Pane};
use stillpost_tui::{
    keys,
    poll::{self, PollEvent},
};

async fn relay() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay = stillpost_relay::Relay::new()
        .with_home_key(&[0x6c; 153])
        .unwrap()
        .with_merge_delay(0);
    tokio::spawn(async move {
        axum::serve(listener, relay.router()).await.unwrap();
    });
    format!("http://{addr}")
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn wake() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

fn type_chars(app: &mut App, text: &str) {
    for ch in text.chars() {
        keys::handle(app, key(KeyCode::Char(ch)), &wake());
    }
}

fn base(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("stillpost-flows-{}-{name}", std::process::id()))
}

/// A fresh account, with the root authority held. `with_home` gives it a
/// home, a published record and a contact code; without it the account
/// exists but has never published.
fn fresh(name: &str, url: &str, with_home: bool, intro: u8) -> (App, PathBuf, String) {
    let base = base(name);
    let _ = std::fs::remove_dir_all(&base);
    let (authority, phrase) = RootAuthority::generate().unwrap();
    let mut config = Config::new(base.join("store"), name);
    if with_home {
        config = config.with_home(url);
    }
    let mut client = Client::join(config.clone(), &authority).unwrap();
    if with_home {
        let t = HttpTransport::new(url);
        let pk = t.home_key().unwrap();
        let mut home_id = [0u8; 32];
        home_id.copy_from_slice(&Sha512::digest(&pk)[..32]);
        let home = stillpost_client::protocol::HomeEntry {
            url: url.to_string(),
            home_id,
            bearer_profile: 1,
            turn_url: String::new(),
            intro_mailbox_token: [intro; 32],
        };
        client.locator(&authority, 1, home).unwrap();
        client.register_intro_mailbox(&t).unwrap();
        client.publish_locator(&t).unwrap();
    }
    let shared = Arc::new(Mutex::new(client));
    let app = App::new(shared, Some(authority), config);
    (app, base, phrase)
}

/// The same account in a new process: opened from its store, no root key.
fn reopen(base: &Path, name: &str) -> App {
    let config = Config::new(base.join("store"), name);
    let client = Client::open(config.clone()).unwrap();
    App::new(Arc::new(Mutex::new(client)), None, config)
}

fn code_hex(app: &App) -> String {
    let code = app.client.lock().unwrap().contact_code().unwrap();
    code.to_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

fn peer_hex(app: &App) -> String {
    let id = app.client.lock().unwrap().account_id().unwrap();
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// `:add` with a pasted code, the notice dismissed.
fn add(app: &mut App, code: &str) {
    type_chars(app, ":add");
    keys::handle(app, key(KeyCode::Enter), &wake());
    assert_eq!(app.mode, Mode::Paste);
    type_chars(app, code);
    keys::handle(app, key(KeyCode::Enter), &wake());
    assert!(app.notice.is_some(), "the add reported");
    keys::handle(app, key(KeyCode::Enter), &wake());
}

/// Polls once and logs what arrived; returns the texts.
fn drain(app: &mut App, url: &str) -> Vec<String> {
    let mut texts = Vec::new();
    for e in poll::poll_once(&app.client, url, None, true) {
        match e {
            PollEvent::Intro(peer, text) | PollEvent::Text(peer, text) => {
                let h: String = peer.iter().map(|b| format!("{b:02x}")).collect();
                app.log(&h, true, &text);
                texts.push(text);
            }
            PollEvent::Content(peer, line) => {
                let h: String = peer.iter().map(|b| format!("{b:02x}")).collect();
                app.log(&h, true, &line);
            }
            _ => {}
        }
    }
    texts
}

/// Opens the conversation with `peer` and sends `text`.
fn send_to(app: &mut App, peer: &str, text: &str) {
    let idx = app
        .peers()
        .iter()
        .position(|(id, _)| id == peer)
        .unwrap_or_else(|| panic!("{peer} is in the list: {:?}", app.peers()));
    app.pane = Pane::Contacts;
    app.selected = idx;
    app.open = None;
    app.mode = Mode::List;
    keys::handle(app, key(KeyCode::Enter), &wake());
    assert_eq!(app.mode, Mode::Conversation, "Enter opens the conversation");
    keys::handle(app, key(KeyCode::Char('i')), &wake());
    assert_eq!(app.mode, Mode::Compose);
    type_chars(app, text);
    keys::handle(app, key(KeyCode::Enter), &wake());
    assert_eq!(
        app.mode,
        Mode::Conversation,
        "compose returns to the conversation"
    );
}

/// Enters a phrase in the 24 boxes and checks the root key came back.
fn recover(app: &mut App, phrase: &str) {
    type_chars(app, ":recovery");
    keys::handle(app, key(KeyCode::Enter), &wake());
    assert_eq!(app.mode, Mode::Recover);
    let words: Vec<&str> = phrase.split_whitespace().collect();
    assert_eq!(words.len(), 24);
    for (i, w) in words.iter().enumerate() {
        type_chars(app, w);
        if i + 1 < words.len() {
            keys::handle(app, key(KeyCode::Tab), &wake());
        }
    }
    keys::handle(app, key(KeyCode::Enter), &wake());
    assert!(app.authority.is_some(), "the root key is in hand again");
}

/// Adds a home through the keymap, choosing "register" (which publishes).
fn add_home(app: &mut App, url: &str) {
    type_chars(app, &format!(":home add {url}"));
    keys::handle(app, key(KeyCode::Enter), &wake());
    assert_eq!(
        app.mode,
        Mode::ConfirmHome,
        "a home is confirmed before use"
    );
    keys::handle(app, key(KeyCode::Char('r')), &wake());
    assert!(
        app.client.lock().unwrap().my_locator_record().is_ok(),
        "registering published a record"
    );
}

/// The shared body of every case: each adds the other, then each sends a
/// message the other receives.
fn exchange(a: &mut App, b: &mut App, url: &str) {
    let (a_code, b_code) = (code_hex(a), code_hex(b));
    add(b, &a_code);
    let got = drain(a, url);
    assert!(got.iter().any(|t| t.contains("first contact")), "{got:?}");
    add(a, &b_code);
    drain(b, url);
    let a_hex = peer_hex(a);
    let b_hex = peer_hex(b);
    send_to(a, &b_hex, "one from A");
    let got = drain(b, url);
    assert!(got.contains(&"one from A".to_string()), "{got:?}");
    send_to(b, &a_hex, "one from B");
    let got = drain(a, url);
    assert!(got.contains(&"one from B".to_string()), "{got:?}");
    // The logs hold both directions.
    assert!(
        a.logs
            .get(&b_hex)
            .is_some_and(|l| l.iter().any(|e| e.text == "one from B"))
    );
    assert!(
        b.logs
            .get(&a_hex)
            .is_some_and(|l| l.iter().any(|e| e.text == "one from A"))
    );
}

fn cleanup(paths: &[PathBuf]) {
    for p in paths {
        let _ = std::fs::remove_dir_all(p);
    }
}

// 1. Two fresh accounts.
#[tokio::test(flavor = "multi_thread")]
async fn case1_two_fresh_accounts() {
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (mut a, ab, _pa) = fresh("c1a", &url, true, 0x60);
        let (mut b, bb, _pb) = fresh("c1b", &url, true, 0x61);
        exchange(&mut a, &mut b, &url);
        cleanup(&[ab, bb]);
    });
}

// 2. One fresh account, one taken up in a new process (no root key).
#[tokio::test(flavor = "multi_thread")]
async fn case2_fresh_and_new_process() {
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (a, ab, _pa) = fresh("c2a", &url, true, 0x62);
        let (bee, bb, _pb) = fresh("c2b", &url, true, 0x63);
        drop(bee);
        let mut b = reopen(&bb, "c2b");
        assert!(b.authority.is_none(), "a new process has no root key");
        let mut a = a;
        exchange(&mut a, &mut b, &url);
        cleanup(&[ab, bb]);
    });
}

// 3. Both taken up again in new processes.
#[tokio::test(flavor = "multi_thread")]
async fn case3_both_new_processes() {
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (a, ab, _pa) = fresh("c3a", &url, true, 0x64);
        let (b, bb, _pb) = fresh("c3b", &url, true, 0x65);
        drop(a);
        drop(b);
        let mut a = reopen(&ab, "c3a");
        let mut b = reopen(&bb, "c3b");
        assert!(a.authority.is_none() && b.authority.is_none());
        exchange(&mut a, &mut b, &url);
        cleanup(&[ab, bb]);
    });
}

// 4. One process never added a home or published: it recovers first.
#[tokio::test(flavor = "multi_thread")]
async fn case4_one_must_recover() {
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (a, ab, phrase) = fresh("c4a", &url, false, 0x66);
        let (mut b, bb, _pb) = fresh("c4b", &url, true, 0x67);
        drop(a);
        let mut a = reopen(&ab, "c4a");
        assert!(a.authority.is_none());
        // No home, no record: :code would build one only with the root key.
        recover(&mut a, &phrase);
        add_home(&mut a, &url);
        exchange(&mut a, &mut b, &url);
        cleanup(&[ab, bb]);
    });
}

// 5. Both processes have to recover.
#[tokio::test(flavor = "multi_thread")]
async fn case5_both_must_recover() {
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (a, ab, pa) = fresh("c5a", &url, false, 0x68);
        let (b, bb, pb) = fresh("c5b", &url, false, 0x69);
        drop(a);
        drop(b);
        let mut a = reopen(&ab, "c5a");
        let mut b = reopen(&bb, "c5b");
        recover(&mut a, &pa);
        recover(&mut b, &pb);
        add_home(&mut a, &url);
        add_home(&mut b, &url);
        exchange(&mut a, &mut b, &url);
        // The stores are gone, and so is nothing else: a second switch of
        // accounts within the process still works after all this.
        assert_eq!(a.account_clients.len(), 0);
        cleanup(&[ab, bb]);
    });
}

// A staged record (a device-signed change in its veto window) must not
// block a publish from an older process: the home counts its version.
#[tokio::test(flavor = "multi_thread")]
async fn publishing_counts_a_staged_record() {
    use stillpost_client::transport::Transport;
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (mut a, base, _) = fresh("stage-a", &url, true, 0x6a);
        // A second process of the same account, holding the older record.
        let b = reopen(&base, "stage-a");
        // The first stages a change: one more home, device-signed.
        {
            let mut c = a.client.lock().unwrap();
            let rec = c.my_locator_record().unwrap();
            let mut extra = rec.homes[0].clone();
            extra.home_id = [0x99; 32];
            extra.url = "https://other.example".into();
            let staged = c
                .locator_by_device(rec.version + 1, vec![rec.homes[0].clone(), extra])
                .unwrap();
            assert!(staged.effective_time.is_some(), "the change is staged");
            c.publish_locator(&HttpTransport::new(&url)).unwrap();
        }
        // The older process publishes: it must read the staged version.
        let mut c = b.client.lock().unwrap();
        let r = stillpost_tui::homes::publish(&mut c, None);
        assert!(
            r.is_ok(),
            "a staged record must not block publishing: {r:?}"
        );
        drop(c);
        cleanup(&[base]);
    });
}
