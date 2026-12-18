//! stillpost-tui: the Stillpost terminal client for PAMP.
//!
//! ```sh
//! # With no account in the store, the TUI opens on its onboarding
//! # screen: create an account, recover one, or add this device:
//! stillpost-tui [--store DIR]
//!
//! # Or skip onboarding with a flag. A new account (the recovery phrase
//! # prints once, before the TUI):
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
use stillpost_client::{Client, Config};

struct Args {
    new_name: Option<String>,
    recover_phrase: Option<String>,
    store: Option<String>,
    poll_seconds: u64,
    hops: Vec<String>,
    pair: Option<String>,
    lora: Option<String>,
    lora_duty: f64,
    insecure_storage: bool,
    account: Option<String>,
}

fn parse_args() -> Option<Args> {
    let mut args = Args {
        new_name: None,
        recover_phrase: None,
        store: None,
        poll_seconds: 10,
        hops: Vec::new(),
        pair: None,
        lora: None,
        lora_duty: 1.0,
        insecure_storage: false,
        account: None,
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
            "--pair" => args.pair = take("--pair"),
            "--hops" => {
                args.hops = take("--hops")
                    .map(|s| s.split(',').map(|u| u.trim().to_string()).collect())
                    .unwrap_or_default()
            }
            "--lora" => args.lora = take("--lora"),
            "--insecure-storage" => args.insecure_storage = true,
            "--account" => args.account = take("--account"),
            "--lora-duty" => {
                args.lora_duty = take("--lora-duty")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1.0)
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
    Some(args)
}

fn print_help() {
    println!(
        "stillpost-tui — the Stillpost terminal client for PAMP\n\
         \n\
         One account per process. An account is its keys; its homes are\n\
         added inside the client (:home add ADDRESS), none by default.\n\
         \n\
           --new NAME            create an account (the phrase prints once)\n\
           --recover PHRASE      recover an account from its phrase\n\
                                 (`--recover -` asks for it without echo and\n\
                                 keeps it out of your shell history)\n\
           --store DIR           where the account lives (default: ~/.stillpost-tui)\n\
           --poll SECONDS        background poll interval (default 10)\n\
           --hops URL[,URL]      send every message through these onion hops\n\
           --pair CODE           join an account as a new device (:pair on the\n\
                                 existing one shows the code)\n\
           --lora PORT,FREQ_HZ,SF,BW_HZ[,FRAME]\n\
                                 a LoRa link through an RNode on a serial port;\n\
                                 :lora TEXT sends on it (sessions only)\n\
           --lora-duty PERCENT   the region's duty-cycle limit (default 1)\n\
           --insecure-storage    keep the device keys in the store file instead\n\
                                 of the platform credential store (Keychain,\n\
                                 Credential Manager, Secret Service)\n\
           --account NAME        open the account in STORE/accounts/NAME\n\
                                 (main, the default, is STORE itself);\n\
                                 :account NAME switches this session only\n\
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
    // Several accounts live side by side: the store itself is "main",
    // and each other is accounts/<name> under it.
    let accounts_root = std::path::PathBuf::from(&store);
    // The default account of a launch: --account, else the store's
    // remembered choice, else "main".
    let global_path = stillpost_tui::settings::GlobalSettings::path(&accounts_root);
    let global_settings = stillpost_tui::settings::GlobalSettings::load(&global_path);
    let initial_account = args
        .account
        .clone()
        .or_else(|| {
            (!global_settings.default_account.is_empty())
                .then(|| global_settings.default_account.clone())
        })
        .unwrap_or_else(|| "main".into());
    let mut config = if initial_account != "main" {
        Config::new(
            accounts_root.join("accounts").join(&initial_account),
            "terminal",
        )
    } else {
        Config::new(&store, "terminal")
    };
    // The device key seeds go to the platform's credential store unless
    // the user opts out (client keystore module): Keychain on macOS,
    // Credential Manager on Windows, Secret Service on Linux.
    if !args.insecure_storage {
        config = config.with_secure_storage();
    }

    let mut onboard_status: Option<String> = None;
    // Set up, recover, or open, in that order of precedence. A session
    // that creates or recovers the account keeps its root authority
    // until it ends, so it can publish the account's record when homes
    // are added; an opened store holds no root key.
    let (client, mut authority) = if let Some(code) = &args.pair {
        // A new device: join, then wait for the existing device to
        // accept (:pair accept there).
        let bytes: Option<Vec<u8>> = (0..code.trim().len())
            .step_by(2)
            .map(|i| u8::from_str_radix(code.trim().get(i..i + 2)?, 16).ok())
            .collect();
        let Some(bytes) = bytes else {
            eprintln!("--pair takes the hex code the other device shows");
            return;
        };
        if let Some(name) = &args.new_name {
            config.device_name = name.clone();
        }
        let pending = match Client::pair_join(config.clone(), &bytes) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("pairing failed: {e}");
                return;
            }
        };
        eprintln!("Joined. Now run :pair accept on the other device; waiting...");
        let mut pending = Some(pending);
        let client = loop {
            std::thread::sleep(std::time::Duration::from_secs(3));
            let p = pending.take().expect("pending");
            match p.try_finish() {
                Ok(Ok(client)) => break client,
                Ok(Err(p)) => pending = Some(p),
                Err(e) => {
                    eprintln!("pairing failed: {e}");
                    return;
                }
            }
        };
        (client, None)
    } else if let Some(given) = &args.recover_phrase {
        // `--recover -` reads the phrase without echoing it, so it lands
        // in no shell history (devices draft: the phrase is never
        // stored, by the client or on its behalf).
        let typed;
        let phrase = if given == "-" {
            match read_masked("  Recovery phrase (words are masked as you type): ") {
                Some(p) => {
                    typed = p;
                    &typed
                }
                None => return,
            }
        } else {
            given
        };
        match Client::recover(config.clone(), phrase) {
            Ok((mut client, authority)) => {
                // A restored device revokes the lost one (architecture
                // draft, "Backup and migration"): through the home given
                // with --relay, where the account's record is logged.
                if let Some(home) = client.homes().first().cloned() {
                    match client
                        .recover_account(&authority, &stillpost_client::HttpTransport::new(&home))
                    {
                        Ok(n) => eprintln!("  recovered: {n} earlier device(s) revoked"),
                        Err(e) => eprintln!("  could not revoke earlier devices yet: {e}"),
                    }
                }
                (client, Some(authority))
            }
            Err(e) => {
                eprintln!("recover failed: {e}");
                return;
            }
        }
    } else if let Some(name) = &args.new_name {
        config.device_name = name.clone();
        let made = stillpost_client::RootAuthority::generate().and_then(|(authority, phrase)| {
            Client::join(config.clone(), &authority).map(|c| (c, authority, phrase))
        });
        match made {
            Ok((client, authority, phrase)) => {
                // The phrase exists only here. Print it before the TUI
                // takes the screen (core draft, "Backup and migration").
                // Architecture draft: the phrase is a single point of
                // failure and the only way back from a lost device, and
                // clients MUST explain this. It is shown once, never
                // stored, never copied and never sent.
                eprintln!();
                eprintln!("  Recovery phrase (write it down, shown once):");
                eprintln!("  {phrase}");
                eprintln!();
                eprintln!("  This phrase is your account. It is the only way back if you lose");
                eprintln!("  every device, and anyone who has it can take the account over.");
                eprintln!("  Write it on paper and keep it somewhere safe. This client does not");
                eprintln!("  store it, copy it or send it anywhere, and cannot show it again.");
                eprintln!();
                eprintln!("  Press Enter to open the client...");
                let _ =
                    std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut String::new());
                (client, Some(authority))
            }
            Err(e) => {
                eprintln!("setup failed: {e}");
                return;
            }
        }
    } else {
        match Client::open(config.clone()) {
            Ok(client) => (client, None),
            // No account yet: the onboarding screen (create, recover,
            // or add this device to an account).
            Err(_) => {
                let mut terminal = init();
                let done = stillpost_tui::onboard::run(&mut terminal, config.clone());
                restore();
                match done {
                    Some(o) => {
                        onboard_status = Some(o.status);
                        (o.client, o.authority)
                    }
                    None => return,
                }
            }
        }
    };
    // A restart for an update handed this session's secrets over fd 3:
    // the root key and the phrase entropy, never through the disk.
    let mut handed_phrase = None;
    if let Some(mut incoming) = stillpost_tui::update::Incoming::from_env() {
        match incoming.read() {
            Ok(h) => {
                if authority.is_none() {
                    if let Some(seed) = &h.root_seed {
                        authority = stillpost_client::RootAuthority::from_seed(seed).ok();
                    }
                }
                if let Some(ent) = h.phrase_entropy {
                    handed_phrase = stillpost_client::protocol::phrase::encode_phrase(&ent).ok();
                }
            }
            Err(e) => eprintln!("update handoff: {e}"),
        }
    }
    let homes = client.homes().to_vec();

    let shared = Arc::new(Mutex::new(client));
    let mut app = App::new(shared.clone(), authority, config.clone());
    app.accounts_root = accounts_root;
    app.active_account = initial_account;
    app.global_settings = global_settings;
    app.global_path = global_path;
    app.held_phrase = handed_phrase;
    // The screen comes back whole after an update restart (no secrets
    // in this file).
    if let Some(sess) = stillpost_tui::update::SessionFile::take(&app.config.storage) {
        if !sess.active_account.is_empty() {
            app.active_account = sess.active_account;
        }
        app.open = sess.open;
        app.selected = sess.selected;
        for (peer, lines) in sess.logs {
            app.logs.insert(
                peer,
                lines
                    .into_iter()
                    .map(|(from_peer, text)| stillpost_tui::app::LogEntry { from_peer, text })
                    .collect(),
            );
        }
    }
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
    app.set_status(if let Some(s) = onboard_status {
        s
    } else if homes.is_empty() {
        "no homes yet: :home add ADDRESS".to_string()
    } else {
        format!(
            "polling {} home(s) every {}s",
            homes.len(),
            args.poll_seconds
        )
    });

    let wake = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<(u64, Vec<poll::PollEvent>)>();
    // A release check at start, in the background: it reads only, and the
    // update itself always waits for the user.
    {
        let update_tx = tx.clone();
        let update_gen = app.generation.clone();
        std::thread::spawn(move || {
            if let Ok(r) = stillpost_tui::update::fetch_latest() {
                if stillpost_tui::update::is_newer(&r.tag, env!("CARGO_PKG_VERSION")) {
                    let _ = update_tx.send((
                        update_gen.load(std::sync::atomic::Ordering::Relaxed),
                        vec![poll::PollEvent::Update(r.tag)],
                    ));
                }
            }
        });
    }
    // A LoRa link through an RNode, configured as agreed out of band
    // with the peer (LoRa draft, "Discovery").
    if let Some(spec) = &args.lora {
        match open_lora(spec, args.lora_duty) {
            Ok(state) => {
                app.lora = Some(Arc::new(Mutex::new(state)));
            }
            Err(e) => {
                eprintln!("--lora: {e}");
                std::process::exit(2);
            }
        }
    }
    poll::spawn(
        shared.clone(),
        args.poll_seconds,
        wake.clone(),
        tx,
        app.lora.clone(),
        app.settings.clone(),
        app.generation.clone(),
        app.ble.clone(),
    );

    let mut terminal = init();
    // The process title, in the terminal's tab or title bar.
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        ratatui::crossterm::terminal::SetTitle(format!("stillpost-tui: {}", config.device_name))
    );
    // The new session is up: the process that spawned us may stop waiting.
    stillpost_tui::update::signal_ready();
    let code = run(&mut terminal, &mut app, &rx, &wake);
    restore();
    if let Err(e) = app.client.lock().expect("client lock").save() {
        eprintln!("save failed: {e}");
    }
    let _ = code;
}

/// The store's default place: the platform data directory
/// (`$XDG_DATA_HOME/stillpost`, or `~/.local/share/stillpost`; `%APPDATA%`
/// on Windows). A store from when the default was `~/.stillpost-tui` is
/// still used when the new one does not exist, so nothing is lost or
/// silently abandoned; `--store` overrides either.
fn dirs_like_default() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let legacy = format!("{home}/.stillpost-tui");
    let fresh = if cfg!(target_os = "windows") {
        match std::env::var("APPDATA") {
            Ok(a) => format!("{a}/stillpost"),
            Err(_) => legacy.clone(),
        }
    } else {
        let data =
            std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share"));
        format!("{data}/stillpost")
    };
    if !std::path::Path::new(&fresh).exists() && std::path::Path::new(&legacy).exists() {
        return legacy;
    }
    fresh
}

/// The terminal title: the account when the store has several, else
/// the device's name.
fn set_title(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    app: &App,
) {
    let many = crate::keys::account_names(app).len() > 1;
    let what = if many {
        format!("stillpost-tui: {}", app.active_account)
    } else {
        format!("stillpost-tui: {}", app.config.device_name)
    };
    let _ = ratatui::crossterm::execute!(
        terminal.backend_mut(),
        ratatui::crossterm::terminal::SetTitle(what)
    );
}

fn run(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
    rx: &std::sync::mpsc::Receiver<(u64, Vec<poll::PollEvent>)>,
    wake: &Arc<AtomicBool>,
) -> std::io::Result<()> {
    loop {
        if app.pending_switch.is_some() {
            let name = app.pending_switch.clone().unwrap_or_default();
            stillpost_tui::keys::switch_account(app, &name);
            app.busy_frames = app.busy_frames.max(1);
        }
        if app.title_dirty {
            set_title(terminal, app);
            app.title_dirty = false;
        }
        if app.dirty {
            terminal.draw(|f| ui::draw(f, app))?;
            app.dirty = false;
        }
        // A key, or the next poll batch, whichever comes first.
        if app.busy_frames > 0 {
            // The activity spinner: a frame every 200 ms while a poll
            // is out, so the status line moves without redrawing when
            // nothing happens.
            app.busy_frames -= 1;
            app.dirty = true;
        }
        if event::poll(Duration::from_millis(200))? {
            if let Event::Key(key) = event::read()? {
                if !keys::handle(app, key, wake) {
                    return Ok(());
                }
                app.dirty = true;
            }
        }
        while let Ok((tag, events)) = rx.try_recv() {
            // A poll that began before the account changed says nothing
            // about the one now on screen.
            if tag != app.generation.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }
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
                    poll::PollEvent::Content(peer, line) => {
                        let hex: String = peer.iter().map(|b| format!("{b:02x}")).collect();
                        app.log(&hex, true, &format!("· {line}"));
                        app.dirty = true;
                    }
                    poll::PollEvent::Sent(peer, text) => {
                        let hex: String = peer.iter().map(|b| format!("{b:02x}")).collect();
                        app.log(&hex, false, &text);
                        app.dirty = true;
                    }
                    poll::PollEvent::Quiet => app.busy_frames = 0,
                    poll::PollEvent::Update(tag) => {
                        app.update_available = Some(tag.clone());
                        app.set_status(format!("{tag} is available: :update applies it"));
                        app.dirty = true;
                    }
                    poll::PollEvent::Failed(why) => {
                        app.set_status(why);
                        app.dirty = true;
                    }
                    poll::PollEvent::Notice(what) => {
                        // Once per distinct line: upkeep repeats some.
                        if !app.seen_notices.contains(&what) {
                            app.show_notice(what.clone());
                            app.seen_notices.push(what.clone());
                        }
                        app.set_status(what);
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

/// Reads a line from the terminal showing `***` per finished word and
/// one `*` per letter of the word in progress: the phrase's length and
/// position stay visible while its words do not. `None` on Ctrl-C.
fn read_masked(prompt: &str) -> Option<String> {
    use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    use ratatui::crossterm::terminal;
    eprint!("{prompt}");
    terminal::enable_raw_mode().ok()?;
    let mut out = String::new();
    let result = loop {
        let Ok(Event::Key(k)) = event::read() else {
            continue;
        };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        match k.code {
            KeyCode::Enter => break Some(out),
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break None,
            KeyCode::Char(' ') => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            KeyCode::Char(c) => out.push(c),
            KeyCode::Backspace => {
                out.pop();
            }
            _ => continue,
        }
        eprint!("\r{prompt}{}  ", stillpost_tui::onboard::mask_phrase(&out));
    };
    let _ = terminal::disable_raw_mode();
    eprintln!();
    result
}

fn open_lora(spec: &str, duty_percent: f64) -> Result<poll::LoraState, String> {
    let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
    let [port, freq, sf, bw, rest @ ..] = parts.as_slice() else {
        return Err("expected PORT,FREQ_HZ,SF,BW_HZ[,FRAME]".into());
    };
    let num = |s: &str, what: &str| s.parse::<u64>().map_err(|_| format!("{what} is a number"));
    let frame = match rest.first() {
        Some(f) => num(f, "FRAME")? as usize,
        None => stillpost_client::lora::MAX_FRAME,
    };
    let link = stillpost_client::lora::LoraLink::new(
        frame,
        num(freq, "FREQ_HZ")? as u32,
        num(sf, "SF")? as u8,
        num(bw, "BW_HZ")? as u32,
        stillpost_client::rnode::RNODE_SYNC_WORD,
    )
    .map_err(|e| e.to_string())?;
    let radio =
        stillpost_client::rnode::RNodeRadio::open(port, &link, 14).map_err(|e| e.to_string())?;
    Ok(poll::LoraState {
        radio: Box::new(radio),
        link,
        duty: stillpost_client::lora::DutyCycle::new(duty_percent / 100.0),
        reassembler: stillpost_client::lora::LoraReassembler::new(
            stillpost_client::lora::RETRY_WINDOW_SECS,
        ),
    })
}
