//! stillpost-tui: the Stillpost terminal client for PAMP.
//!
//! ```sh
//! # A new account (the recovery phrase prints once, before the TUI):
//! stillpost-tui --new alice --relay https://home.example [--relay2 https://home2.example] [--store DIR]
//!
//! # An existing store:
//! stillpost-tui --store DIR --relay https://home.example [--relay2 ...]
//!
//! # Recover from the phrase into a fresh store:
//! stillpost-tui --recover "phrase words ..." --new-name alice --store DIR --relay ...
//! ```
//!
//! One account per process (the decided design). The TUI polls both
//! homes in the background on `--poll` seconds (default 10) and `r`
//! refreshes immediately. There is no camera in a terminal: contacts
//! arrive by pasting a code (`:add`), and Stillcode *scanning* is the
//! Android client's path — this TUI shows its own code as art
//! (`:mycode`) so a peer with a camera can photograph the terminal.

use stillpost_tui::{app, keys, poll, ui};

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ratatui::crossterm::event::{self, Event};
use ratatui::{Terminal, init, restore};

use app::{App, Mode};
use stillpost_client::transport::Transport;
use stillpost_client::{Client, Config, HttpTransport};

struct Args {
    new_name: Option<String>,
    recover_phrase: Option<String>,
    store: Option<String>,
    relay: String,
    relay2: Option<String>,
    poll_seconds: u64,
    hops: Vec<String>,
}

fn parse_args() -> Option<Args> {
    let mut args = Args {
        new_name: None,
        recover_phrase: None,
        store: None,
        relay: String::new(),
        relay2: None,
        poll_seconds: 10,
        hops: Vec::new(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut take = |flag: &str| -> Option<String> {
            let _ = flag;
            it.next()
        };
        match a.as_str() {
            "--new" => args.new_name = take("--new"),
            "--recover" => args.recover_phrase = take("--recover"),
            "--store" => args.store = take("--store"),
            "--relay" => args.relay = take("--relay").unwrap_or_default(),
            "--relay2" => args.relay2 = take("--relay2"),
            "--hops" => {
                args.hops = take("--hops")
                    .map(|s| s.split(',').map(|u| u.trim().to_string()).collect())
                    .unwrap_or_default()
            }
            "--poll" => {
                args.poll_seconds = take("--poll").and_then(|s| s.parse().ok()).unwrap_or(10)
            }
            "--help" | "-h" => {
                print_help();
                return None;
            }
            other => {
                eprintln!("unknown argument {other} (try --help)");
                return None;
            }
        }
    }
    if args.relay.is_empty() {
        eprintln!("--relay is required (try --help)");
        return None;
    }
    Some(args)
}

fn print_help() {
    println!(
        "stillpost-tui — the Stillpost terminal client for PAMP\n\
         \n\
         One account per process.\n\
         \n\
           --new NAME            create an account (the phrase prints once)\n\
           --recover PHRASE      recover an account from its phrase\n\
           --store DIR           where the account lives (default: ~/.stillpost-tui)\n\
           --relay URL           the account's home (required)\n\
           --relay2 URL          the second home, as the drafts require\n\
           --poll SECONDS        background poll interval (default 10)\n\
           --hops URL[,URL]      send every message through these onion hops\n\
         \n\
         Keys: j/k or arrows move - Enter opens - i writes - r refreshes\n\
         now - Tab switches panes - Esc backs out - : commands (:help).\n\
         \n\
         No camera in a terminal: :add pastes a contact code, :mycode\n\
         shows this account's code as Stillcode art for a peer with a\n\
         camera (the Android client's path)."
    );
}

fn main() {
    let args = match parse_args() {
        Some(a) => a,
        None => return,
    };
    let store = args.store.clone().unwrap_or_else(|| dirs_like_default());
    let mut config = Config::new(&args.relay, store, "terminal");
    if let Some(r2) = &args.relay2 {
        config = config.with_second_relay(r2.clone());
    }

    // Set up, recover, or open — in that order of precedence.
    let (mut client, authority, phrase_shown) = if let Some(phrase) = &args.recover_phrase {
        match Client::recover(config.clone(), phrase) {
            Ok((client, authority)) => (client, Some(authority), false),
            Err(e) => {
                eprintln!("recover failed: {e}");
                return;
            }
        }
    } else if let Some(name) = &args.new_name {
        config.device_name = name.clone();
        match Client::setup(config.clone()) {
            Ok((client, phrase)) => {
                // The phrase exists only here. Print it before the TUI
                // takes the screen (core draft, "Backup and migration").
                eprintln!();
                eprintln!("  Recovery phrase (write it down, shown once):");
                eprintln!("  {phrase}");
                eprintln!();
                eprintln!("  Press Enter to open the client...");
                let _ =
                    std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut String::new());
                (client, None, true)
            }
            Err(e) => {
                eprintln!("setup failed: {e}");
                return;
            }
        }
    } else {
        match Client::open(config.clone()) {
            Ok(client) => (client, None, false),
            Err(e) => {
                eprintln!("no account in the store ({e}); pass --new NAME or --recover PHRASE");
                return;
            }
        }
    };
    let _ = phrase_shown;

    // A new or recovered account publishes its first locator before
    // the TUI opens; an existing store already has one. The intro
    // mailbox token is fresh randomness (the relay's first-claim rule
    // binds a token to the first account that registers it).
    {
        let transport = HttpTransport::new(&config.relay);
        if let Some(authority) = &authority {
            let home_pk = transport
                .home_key()
                .map_err(|e| eprintln!("home key: {e}"))
                .ok();
            if let Some(home_pk) = home_pk {
                use sha2::{Digest, Sha512};
                let mut home_id = [0u8; 32];
                home_id.copy_from_slice(&Sha512::digest(&home_pk)[..32]);
                let mut intro_token = [0u8; 32];
                getrandom::fill(&mut intro_token).expect("intro token randomness");
                let home = stillpost_client::protocol::HomeEntry {
                    url: config.relay.clone(),
                    home_id,
                    bearer_profile: 1,
                    turn_url: String::new(),
                    intro_mailbox_token: intro_token,
                };
                if let Err(e) = client.locator(authority, 1, home) {
                    eprintln!("locator build: {e}");
                }
            }
        }
        if let Err(e) = client.register_intro_mailbox(&transport) {
            eprintln!("intro mailbox: {e}");
        }
        if let Err(e) = client.publish_locator(&transport) {
            eprintln!("locator publish: {e}");
        }
    }

    let shared = Arc::new(Mutex::new(client));
    let mut app = App::new(shared.clone(), authority, config.clone());
    // Each hop's signed record is read and checked once, at start.
    for url in &args.hops {
        match Client::onion_hop(url) {
            Ok(hop) => app.hops.push(hop),
            Err(e) => {
                eprintln!("onion hop {url}: {e}");
                std::process::exit(2);
            }
        }
    }
    app.set_status(format!(
        "polling {} every {}s",
        config.relay, args.poll_seconds
    ));

    let wake = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<Vec<poll::PollEvent>>();
    poll::spawn(
        shared.clone(),
        config.relay.clone(),
        config.second_relay.clone(),
        args.poll_seconds,
        wake.clone(),
        tx,
    );

    let mut terminal = init();
    let code = run(&mut terminal, &mut app, &rx, &wake);
    restore();
    if let Err(e) = app.client.lock().expect("client lock").save() {
        eprintln!("save failed: {e}");
    }
    let _ = code;
}

fn dirs_like_default() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    format!("{home}/.stillpost-tui")
}

fn run(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
    rx: &std::sync::mpsc::Receiver<Vec<poll::PollEvent>>,
    wake: &Arc<AtomicBool>,
) -> std::io::Result<()> {
    loop {
        if app.dirty {
            terminal.draw(|f| ui::draw(f, app))?;
            app.dirty = false;
        }
        // A key, or the next poll batch, whichever comes first.
        if event::poll(Duration::from_millis(200))? {
            if let Event::Key(key) = event::read()? {
                if !keys::handle(app, key, wake) {
                    return Ok(());
                }
                app.dirty = true;
            }
        }
        while let Ok(events) = rx.try_recv() {
            for e in events {
                match e {
                    poll::PollEvent::Intro(peer, text) => {
                        let hex: String = peer.iter().map(|b| format!("{b:02x}")).collect();
                        app.log(&hex, true, &text);
                        if app.mode == Mode::List && app.open.is_none() {
                            app.selected = 0;
                        }
                        app.dirty = true;
                    }
                    poll::PollEvent::Text(peer, text) => {
                        let hex: String = peer.iter().map(|b| format!("{b:02x}")).collect();
                        app.log(&hex, true, &text);
                        app.set_status("new mail");
                        app.dirty = true;
                    }
                    poll::PollEvent::Quiet => {}
                    poll::PollEvent::Failed(why) => {
                        app.set_status(why);
                        app.dirty = true;
                    }
                    poll::PollEvent::Home(why) => {
                        // Loud, but once per distinct refusal: the poll
                        // repeats it every tick.
                        if app.home_alert.as_deref() != Some(why.as_str()) {
                            app.show_notice(format!("HOME REFUSED\n\n{why}"));
                            app.home_alert = Some(why.clone());
                        }
                        app.set_status(format!("home refused: {why}"));
                        app.dirty = true;
                    }
                }
            }
        }
    }
}
