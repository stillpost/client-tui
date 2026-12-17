//! The keymap, the poller and the view, driven headless against a real
//! relay: every assertion below runs the same code the terminal runs.
//! `TestBackend` paints the buffer the screen would show.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, buffer::Buffer};
use sha2::{Digest, Sha512};

use stillpost_client::transport::Transport;
use stillpost_client::{Client, Config, HttpTransport};

use stillpost_tui::app::App;
use stillpost_tui::keys;
use stillpost_tui::poll::{self, PollEvent};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("stillpost-tui-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn relay() -> String {
    relay_with(stillpost_relay::Relay::new()).await
}

async fn relay_with(relay: stillpost_relay::Relay) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay = relay.with_merge_delay(0);
    tokio::spawn(async move {
        axum::serve(listener, relay.router()).await.unwrap();
    });
    format!("http://{addr}")
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// An App wired to a fresh account on `url`, plus the account's
/// authority (kept, as the TUI keeps it, for locator actions).
/// An App wired to a fresh account on `url`. The locator setup runs
/// while the caller still owns the authority; it moves into the App
/// afterwards (the root key is not Clone-able by design).
fn account(name: &str, url: &str, intro_token: [u8; 32]) -> (App, std::path::PathBuf) {
    let base = temp_dir(name);
    let (authority, _phrase) = stillpost_client::RootAuthority::generate().unwrap();
    let config = Config::new(base.join("store"), name).with_home(url);
    let mut client = Client::join(config.clone(), &authority).unwrap();
    let transport = HttpTransport::new(url);
    let home_pk = transport.home_key().unwrap();
    let mut home_id = [0u8; 32];
    home_id.copy_from_slice(&Sha512::digest(&home_pk)[..32]);
    let home = stillpost_client::protocol::HomeEntry {
        url: url.to_string(),
        home_id,
        bearer_profile: 1,
        turn_url: String::new(),
        intro_mailbox_token: intro_token,
    };
    client.locator(&authority, 1, home).unwrap();
    client.register_intro_mailbox(&transport).unwrap();
    client.publish_locator(&transport).unwrap();
    let shared = Arc::new(Mutex::new(client));
    let app = App::new(shared, Some(authority), config);
    (app, base)
}

fn wake() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

fn type_chars(app: &mut App, text: &str) {
    for ch in text.chars() {
        keys::handle(app, key(KeyCode::Char(ch)), &wake());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_terminals_exchange_first_contact_and_replies() {
    let url = relay().await;
    let (mut alice, _a_base) = account("alice", &url, [0x3c; 32]);
    let (mut bob, _b_base) = account("bob", &url, [0x3d; 32]);
    // Alice's account() already published her locator; her contact
    // code is what Bob pastes (no camera in a terminal).
    let alice_code = alice.client.lock().unwrap().contact_code().unwrap();
    let code_hex: String = alice_code
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    // Bob: :add, paste the code, Enter — first contact through the log.
    type_chars(&mut bob, ":add");
    keys::handle(&mut bob, key(KeyCode::Enter), &wake());
    assert_eq!(bob.mode, stillpost_tui::app::Mode::Paste);
    type_chars(&mut bob, &code_hex);
    keys::handle(&mut bob, key(KeyCode::Enter), &wake());
    assert!(bob.notice.is_some(), "the first contact reported");
    keys::handle(&mut bob, key(KeyCode::Enter), &wake()); // dismiss
    assert_eq!(bob.peers().len(), 1, "Bob's list shows Alice");
    assert_eq!(bob.selected, 0, "the new peer is selected");

    // Alice's poller picks the first message up.
    let events = poll::poll_once(&alice.client, &url, None, true);
    assert!(
        events.iter().any(|e| matches!(e, PollEvent::Intro(_, _))),
        "Alice sees the first message"
    );
    for e in events {
        if let PollEvent::Intro(peer, text) = e {
            let h: String = peer.iter().map(|b| format!("{b:02x}")).collect();
            alice.log(&h, true, &text);
        }
    }
    // Alice's list shows Bob as an unnamed session; she names him.
    assert_eq!(alice.sessions_without_contact().len(), 1);
    let bob_hex = alice.sessions_without_contact()[0].clone();
    type_chars(&mut alice, &format!(":names {} Bob", &bob_hex[..8]));
    keys::handle(&mut alice, key(KeyCode::Enter), &wake());
    assert!(
        alice.contacts().iter().any(|(_, n)| n == "Bob"),
        "the :names command named the peer"
    );

    // Alice opens the conversation and writes back; the reply is a real
    // deposit with an ack.
    alice.pane = stillpost_tui::app::Pane::Contacts;
    alice.selected = 0;
    keys::handle(&mut alice, key(KeyCode::Enter), &wake()); // open
    assert_eq!(alice.mode, stillpost_tui::app::Mode::Conversation);
    keys::handle(&mut alice, key(KeyCode::Char('i')), &wake()); // compose
    assert_eq!(alice.mode, stillpost_tui::app::Mode::Compose);
    type_chars(&mut alice, "hello from the terminal");
    keys::handle(&mut alice, key(KeyCode::Enter), &wake()); // send
    assert_eq!(
        alice.mode,
        stillpost_tui::app::Mode::Conversation,
        "compose returns to the conversation"
    );
    let log = alice.logs.get(&bob_hex).unwrap();
    assert!(log.last().unwrap().text.contains("hello from the terminal"));

    // Bob's poller receives the reply, and the keymap leaves it on the
    // conversation when the notice is dismissed.
    let events = poll::poll_once(&bob.client, &url, None, true);
    let mut got_reply = false;
    for e in events {
        if let PollEvent::Text(peer, text) = e {
            let h: String = peer.iter().map(|b| format!("{b:02x}")).collect();
            let aid = alice.client.lock().unwrap().account_id().unwrap();
            let aid_hex: String = aid.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(h, aid_hex);
            bob.log(&h, true, &text);
            got_reply = text.contains("hello from the terminal");
        }
    }
    assert!(got_reply, "Bob received Alice's reply");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_view_paints_the_panes_and_the_profile_art() {
    let url = relay().await;
    let (mut alice, _base) = account("view", &url, [0x3e; 32]);
    // A peer id in the log so the conversation pane has content.
    let peer_hex = "11".repeat(48);
    alice.log(&peer_hex, true, "a line of mail");
    alice.log(&peer_hex, false, "a line of ours");
    alice.open = Some(peer_hex.clone());

    let mut term = Terminal::new(TestBackend::new(100, 36)).unwrap();
    term.draw(|f| stillpost_tui::ui::draw(f, &mut alice))
        .unwrap();
    let buf: Buffer = term.backend().buffer().clone();
    let text: String = buf.content().iter().map(|c| c.symbol()).collect();
    for needle in [
        "stillpost",
        "contacts",
        "conversation",
        "a line of mail",
        "a line of ours",
    ] {
        assert!(text.contains(needle), "the buffer shows {needle:?}");
    }

    // The profile overlay paints the Stillcode art and the hex.
    alice.mode = stillpost_tui::app::Mode::Profile;
    term.draw(|f| stillpost_tui::ui::draw(f, &mut alice))
        .unwrap();
    let text: String = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("contact code"));
    assert!(text.contains('█') || text.contains('▀') || text.contains('▄'));
    let code = alice.client.lock().unwrap().contact_code().unwrap();
    let hex: String = code.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
    // The buffer holds the hex in two 64-character lines (the buffer
    // string interleaves row padding, so match the two halves).
    let first = &hex[..32];
    let second = &hex[64..96];
    assert!(
        text.contains(first) && text.contains(second),
        "the hex lines are drawn"
    );
}

#[test]
fn the_paste_parser_refuses_junk_and_takes_the_url_form() {
    assert!(stillpost_tui::codes::parse_contact_code("nope").is_none());
    assert!(stillpost_tui::codes::parse_contact_code(&"0".repeat(127)).is_none());
    let code = stillpost_client::protocol::ContactCode {
        token: [1; 32],
        salt: [2; 16],
        intro_secret: [3; 16],
    };
    let hex: String = code.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        stillpost_tui::codes::parse_contact_code(&format!("stillpost://pair?code={hex}")),
        Some(code)
    );
    assert_eq!(
        stillpost_tui::codes::peer_id(&"ab".repeat(48)),
        Some([0xab; 48])
    );
    assert_eq!(stillpost_tui::codes::peer_id("short"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn quit_keys_leave_cleanly() {
    let url = relay().await;
    let (mut alice, _base) = account("quit", &url, [0xf1; 32]);
    // q in the list leaves.
    assert!(!keys::handle(&mut alice, key(KeyCode::Char('q')), &wake()));
    // :quit too, from anywhere.
    let (mut alice, _base) = account("quit2", &url, [0xf2; 32]);
    type_chars(&mut alice, ":quit");
    assert!(!keys::handle(&mut alice, key(KeyCode::Enter), &wake()));
    // Ctrl-C always leaves.
    let (mut alice, _base) = account("quit3", &url, [0xf3; 32]);
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(!keys::handle(&mut alice, ctrl_c, &wake()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_canary_is_shown_loudly() {
    use stillpost_client::protocol::Statement;
    const SEED: [u8; 153] = [0x4d; 153];
    let bucket = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 60;
    let with_canary = stillpost_relay::Relay::new().with_home_key(&SEED).unwrap();
    with_canary
        .publish_statement(Statement::Canary {
            bucket,
            sequence: 0,
            previous: [0u8; 32],
        })
        .unwrap();
    let url = relay_with(with_canary).await;
    let (alice, _base) = account("canary", &url, [0xc1; 32]);
    assert!(alice.client.lock().unwrap().pinned_home_key.is_some());
    let events = tokio::task::block_in_place(|| poll::poll_once(&alice.client, &url, None, true));
    assert!(
        !events.iter().any(|e| matches!(e, PollEvent::Home(_))),
        "a current canary is quiet"
    );
    // The same home (same key) with its canary gone.
    let silent = relay_with(stillpost_relay::Relay::new().with_home_key(&SEED).unwrap()).await;
    let events =
        tokio::task::block_in_place(|| poll::poll_once(&alice.client, &silent, None, true));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, PollEvent::Home(w) if w.contains("canary gone"))),
        "silence after a canary is a loud refusal: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_honest_home_probes_clean() {
    let url = relay().await;
    let (alice, _base) = account("probe", &url, [0xc7; 32]);
    let events = tokio::task::block_in_place(|| poll::probe_once(&alice.client, &url));
    assert!(events.is_empty(), "{events:?}");
}

async fn hop_relay(seed: u8) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let relay = stillpost_relay::Relay::new()
        .with_home_key(&[seed; 153])
        .unwrap()
        .with_public_url(url.clone())
        .with_insecure_outbound();
    tokio::spawn(async move { axum::serve(listener, relay.router()).await.unwrap() });
    url
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_through_onion_hops_arrives() {
    let url = relay().await;
    let hop = hop_relay(0x6e).await;
    let (mut alice, _a) = account("onion-a", &url, [0xd1; 32]);
    let (mut bob, _b) = account("onion-b", &url, [0xd2; 32]);
    // First contact, Bob to Alice, by paste.
    let code = alice.client.lock().unwrap().contact_code().unwrap();
    let hex: String = code.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
    tokio::task::block_in_place(|| {
        type_chars(&mut bob, ":add");
        keys::handle(&mut bob, key(KeyCode::Enter), &wake());
        type_chars(&mut bob, &hex);
        keys::handle(&mut bob, key(KeyCode::Enter), &wake());
        keys::handle(&mut bob, key(KeyCode::Enter), &wake());
        for e in poll::poll_once(&alice.client, &url, None, true) {
            if let PollEvent::Intro(peer, text) = e {
                let h: String = peer.iter().map(|b| format!("{b:02x}")).collect();
                alice.log(&h, true, &text);
            }
        }
        // Alice replies through one hop.
        alice.hops = vec![stillpost_client::Client::onion_hop(&hop).unwrap()];
        alice.pane = stillpost_tui::app::Pane::Contacts;
        alice.selected = 0;
        keys::handle(&mut alice, key(KeyCode::Enter), &wake());
        keys::handle(&mut alice, key(KeyCode::Char('i')), &wake());
        type_chars(&mut alice, "via the onion");
        keys::handle(&mut alice, key(KeyCode::Enter), &wake());
        assert!(alice.status.contains("no receipt"), "{}", alice.status);
        let mut got = false;
        for _ in 0..60 {
            for e in poll::poll_once(&bob.client, &url, None, true) {
                if let PollEvent::Text(_, text) = e {
                    got |= text.contains("via the onion");
                }
            }
            if got {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(got, "Bob received the onion reply");
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn homes_are_added_like_spt_relays() {
    let url = relay().await;
    let base = temp_dir("homes");
    let (authority, _phrase) = stillpost_client::RootAuthority::generate().unwrap();
    // An account is its keys: no homes at all to start.
    let config = Config::new(base.join("store"), "homes");
    let client = Client::join(config.clone(), &authority).unwrap();
    assert!(client.homes().is_empty());
    let mut app = App::new(
        Arc::new(Mutex::new(client)),
        Some(authority),
        config.clone(),
    );

    tokio::task::block_in_place(|| {
        // Sending with no home says so instead of guessing one.
        type_chars(&mut app, ":publish");
        keys::handle(&mut app, key(KeyCode::Enter), &wake());
        assert!(app.notice.as_deref().unwrap().contains("no homes"));
        keys::handle(&mut app, key(KeyCode::Enter), &wake());

        // :home add looks the home up and shows its fingerprint first.
        let host = url.trim_start_matches("http://").to_string();
        type_chars(&mut app, &format!(":home add {host}"));
        keys::handle(&mut app, key(KeyCode::Enter), &wake());
        assert_eq!(app.mode, stillpost_tui::app::Mode::ConfirmHome);
        let prompt = app.notice.clone().unwrap();
        assert!(prompt.contains("fingerprint"), "{prompt}");
        assert!(prompt.contains("not registered"), "{prompt}");
        // r: trust and register (publish this account's record there).
        keys::handle(&mut app, key(KeyCode::Char('r')), &wake());
        assert!(app.status.contains("published"), "{}", app.status);
        let c = app.client.lock().unwrap();
        assert_eq!(c.homes(), &[url.clone()]);
        assert!(c.pinned_home_key.is_some());
        assert!(
            c.contact_code().is_ok(),
            "the account now has a contact code"
        );
    });

    // A second device of the same account (a fresh store, recovered from
    // the same keys) sees that the account is already registered there.
    let app_client = app.client.lock().unwrap();
    let found = stillpost_tui::homes::lookup(&app_client, &url);
    assert!(found.is_err(), "adding the same home twice is refused");
    drop(app_client);
    let other = temp_dir("homes-other");
    let fresh = Client::join(
        Config::new(other.join("store"), "other"),
        app.authority.as_ref().unwrap(),
    )
    .unwrap();
    let found = stillpost_tui::homes::lookup(&fresh, &url).unwrap();
    assert!(
        tokio::task::block_in_place(|| stillpost_tui::homes::registered_at(&fresh, &found)),
        "the account's record at that home names it"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_device_pairs_through_the_keymap() {
    let url = relay().await;
    let (mut alice, _base) = account("pair-a", &url, [0xe1; 32]);
    let other = temp_dir("pair-b");
    tokio::task::block_in_place(|| {
        type_chars(&mut alice, ":pair");
        keys::handle(&mut alice, key(KeyCode::Enter), &wake());
        assert_eq!(alice.mode, stillpost_tui::app::Mode::Pair);
        let shown = alice.pair_code.clone().unwrap();
        // The view shows the code itself, hex.
        let hex: String = shown.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        keys::handle(&mut alice, key(KeyCode::Esc), &wake()); // close the view
        let pending =
            Client::pair_join(Config::new(other.join("store"), "laptop"), &bytes).unwrap();
        // Not accepted yet: the join waits.
        let pending = match pending.try_finish().unwrap() {
            Ok(_) => panic!("finished before the accept"),
            Err(p) => p,
        };
        type_chars(&mut alice, ":pair accept");
        keys::handle(&mut alice, key(KeyCode::Enter), &wake());
        assert!(
            alice
                .notice
                .clone()
                .unwrap()
                .contains("added to this account")
        );
        let laptop = match pending.try_finish().unwrap() {
            Ok(c) => c,
            Err(_) => panic!("the accept did not reach the new device"),
        };
        assert_eq!(
            laptop.account_id().unwrap(),
            alice.client.lock().unwrap().account_id().unwrap()
        );
        // The phone's poll accepts the laptop's own-device session; this
        // account's own devices never show as a peer.
        poll::poll_once(&alice.client, &url, None, true);
        assert_eq!(
            alice.client.lock().unwrap().peer_accounts().len(),
            1,
            "a session with the laptop exists"
        );
        assert!(alice.peers().is_empty(), "and it is not listed as a peer");
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_switch_is_session_only() {
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (mut a, root) = account("one", &url, [0x31; 32]);
        let (b, other) = account("two", &url, [0x32; 32]);
        // "two" lives under the first account's store: accounts/two.
        let two_dir = root.join("store").join("accounts").join("two");
        std::fs::create_dir_all(two_dir.parent().unwrap()).unwrap();
        std::fs::rename(other.join("store"), &two_dir).unwrap();
        drop(b);
        a.accounts_root = root.join("store");
        a.global_path = stillpost_tui::settings::GlobalSettings::path(&a.accounts_root);
        a.active_account = "main".into();
        let one_id = a.client.lock().unwrap().account_id().unwrap();
        // :account two switches this session.
        type_chars(&mut a, ":account two");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        let two_id = a.client.lock().unwrap().account_id().unwrap();
        assert_ne!(one_id, two_id, "the session is on another account");
        assert_eq!(a.active_account, "two");
        // :accounts opens the account menu: Enter switches to the
        // selected account (the first is main), Esc closes.
        type_chars(&mut a, ":accounts");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.mode, stillpost_tui::app::Mode::Accounts);
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.client.lock().unwrap().account_id().unwrap(), one_id);
        assert_eq!(a.active_account, "main");
        // And back again by name: the switch is not written anywhere.
        type_chars(&mut a, ":account main");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.client.lock().unwrap().account_id().unwrap(), one_id);
        // The default account is a store-wide setting: a launch opens it.
        type_chars(&mut a, ":settings default_account two");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.global_settings.default_account, "two");
        assert_eq!(
            stillpost_tui::settings::GlobalSettings::load(&a.global_path).default_account,
            "two"
        );
        // An account that does not exist is refused.
        type_chars(&mut a, ":settings default_account nope");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.global_settings.default_account, "two");
        // A missing account is refused with a way to make one.
        type_chars(&mut a, ":account nope");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        let notice = a.notice.clone().unwrap();
        assert!(notice.contains("onboarding"), "{notice}");
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_can_be_made_in_session() {
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (mut a, root) = account("maker", &url, [0x33; 32]);
        a.accounts_root = root.join("store");
        a.global_path = stillpost_tui::settings::GlobalSettings::path(&a.accounts_root);
        let before = a.client.lock().unwrap().account_id().unwrap();
        type_chars(&mut a, ":account new second");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.active_account, "second");
        let after = a.client.lock().unwrap().account_id().unwrap();
        assert_ne!(before, after);
        // The phrase was shown once, and is stored nowhere in the store.
        let notice = a.notice.clone().unwrap();
        assert!(notice.contains("Recovery phrase"), "{notice}");
        let words: Vec<&str> = notice
            .lines()
            .find(|l| l.split_whitespace().count() >= 12)
            .map(|l| l.split_whitespace().collect())
            .unwrap_or_default();
        assert!(words.len() >= 12, "a phrase was shown: {notice}");
        let mut all = String::new();
        for e in std::fs::read_dir(a.accounts_root.join("accounts").join("second"))
            .unwrap()
            .flatten()
        {
            all.push_str(&std::fs::read_to_string(e.path()).unwrap_or_default());
        }
        let phrase_line = notice
            .lines()
            .find(|l| l.split_whitespace().count() >= 12)
            .unwrap()
            .trim();
        assert!(
            !all.contains(phrase_line),
            "the whole phrase is stored, not just a word of it"
        );
        // It is listed now, and the authority for this session is kept.
        assert!(keys::account_names(&a).contains(&"second".to_string()));
        assert!(a.authority.is_some());
        // Switching away and back, in this process, keeps it: the phrase
        // is asked for once per account per process, not per switch.
        type_chars(&mut a, ":account main");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert!(a.authority.is_some(), "main's root key is back");
        type_chars(&mut a, ":account second");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert!(a.authority.is_some(), "second's root key came back too");
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn the_phrase_saves_encrypted_and_opens_again() {
    let url = relay().await;
    tokio::task::block_in_place(|| {
        let (mut a, base) = account("phrase-file", &url, [0x44; 32]);
        // A phrase held for the session, as :account new leaves it.
        let phrase = "one two three four five six seven eight nine ten eleven twelve \
                      thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty \
                      twentyone twentytwo twentythree twentyfour";
        a.held_phrase = Some(phrase.into());
        type_chars(&mut a, ":recovery");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.mode, stillpost_tui::app::Mode::Phrase);
        // s starts the save, with the path typed after it.
        keys::handle(&mut a, key(KeyCode::Char('s')), &wake());
        assert_eq!(a.mode, stillpost_tui::app::Mode::Command);
        let path = base.join("phrase.enc");
        type_chars(&mut a, &format!("{}", path.display()));
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.mode, stillpost_tui::app::Mode::Passphrase);
        type_chars(&mut a, "correct horse");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert!(path.exists());
        // The file is encrypted: the phrase is not in it.
        let raw = std::fs::read(&path).unwrap();
        assert!(
            !raw.windows(5).any(|w| w == b"seven"),
            "the phrase is sealed"
        );
        // Open it again with the same passphrase (the view closes first:
        // its keys would eat the command).
        keys::handle(&mut a, key(KeyCode::Esc), &wake());
        a.held_phrase = None;
        type_chars(&mut a, &format!(":recovery open {}", path.display()));
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.mode, stillpost_tui::app::Mode::Passphrase);
        type_chars(&mut a, "correct horse");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert_eq!(a.mode, stillpost_tui::app::Mode::Phrase);
        assert_eq!(a.held_phrase.as_deref(), Some(phrase));
        keys::handle(&mut a, key(KeyCode::Esc), &wake());
        // A wrong passphrase opens nothing.
        a.held_phrase = None;
        type_chars(&mut a, &format!(":recovery open {}", path.display()));
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        type_chars(&mut a, "wrong");
        keys::handle(&mut a, key(KeyCode::Enter), &wake());
        assert!(a.held_phrase.is_none());
        // The failure is shown, not swallowed.
        assert_eq!(a.mode, stillpost_tui::app::Mode::Notice);
    });
}
