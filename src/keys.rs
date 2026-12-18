//! The layered keymap: every key first tries the active mode, then
//! falls back to the global keys. Both worlds work at once (the user
//! chose a combination): vim letters `j`/`k` and the arrows both move,
//! `i` composes, `Enter` opens, `Esc` backs out, `:` commands, `Tab`
//! switches panes, `r` refreshes now. Returns false when the TUI should
//! exit, so the caller can restore the terminal and save the store.
//!
//! Commands (`:` from the list): `:add` paste a contact code, `:mycode`
//! the profile view, `:publish` re-publish the locator, `:names <hex
//! prefix> <name>` name a peer, `:backup <password> <path>`, `:help`,
//! `:quit`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{App, Mode, Pane};
use crate::codes;
use stillpost_client::{Contact, HttpTransport};

/// Handles one key. Returns false when the TUI should exit.
pub fn handle(app: &mut App, key: KeyEvent, wake: &Arc<AtomicBool>) -> bool {
    // Ctrl-C always leaves, from any mode.
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return false;
    }
    // A notice is dismissed by any key, back to where we were.
    if app.mode == Mode::Notice {
        app.mode = if app.open.is_some() {
            Mode::Conversation
        } else {
            Mode::List
        };
        app.notice = None;
        return true;
    }
    match app.mode {
        Mode::Compose => handle_compose(app, key, wake),
        Mode::Command => handle_command(app, key, wake),
        Mode::Paste => handle_paste(app, key),
        Mode::Profile => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                app.mode = Mode::List;
                true
            }
            KeyCode::Char('c') => {
                let code = app.client.lock().expect("client lock").contact_code();
                match code.map(|c| copy_to_clipboard(&crate::codes::contact_code_hex(&c))) {
                    Ok(Ok(())) => {
                        app.set_status("contact code copied: clear the clipboard after sharing it")
                    }
                    Ok(Err(e)) => app.set_status(format!("could not copy: {e}")),
                    Err(e) => app.set_status(format!("no code to copy: {e}")),
                }
                true
            }
            _ => true,
        },
        Mode::List | Mode::Conversation => handle_browse(app, key, wake),
        Mode::Notice => true,
        Mode::ConfirmHome => handle_confirm_home(app, key),
        Mode::Settings => handle_settings(app, key),
        Mode::Accounts => handle_accounts(app, key),
        Mode::Recover => handle_recover(app, key),
        Mode::Passphrase => handle_passphrase(app, key),
        Mode::Pair => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    app.pair_code = None;
                    app.mode = Mode::List;
                }
                KeyCode::Char('c') => {
                    if let Some(code) = app.pair_code.clone() {
                        match copy_to_clipboard(&code) {
                            Ok(()) => app.set_status("pairing code copied: paste it on the new device, then :pair accept here"),
                            Err(e) => app.set_status(format!("could not copy: {e}")),
                        }
                    }
                }
                _ => {}
            }
            true
        }
        Mode::Phrase => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => app.mode = Mode::List,
                KeyCode::Char('c') => {
                    if let Some(phrase) = app.held_phrase.clone() {
                        match copy_to_clipboard(&phrase) {
                            Ok(()) => app.set_status("copied: clear the clipboard when done"),
                            Err(e) => app.set_status(format!("could not copy: {e}")),
                        }
                    }
                }
                KeyCode::Char('s') => {
                    app.mode = Mode::Command;
                    app.input = "recovery save ".into();
                    refresh_suggestions(app);
                }
                _ => {}
            }
            true
        }
        Mode::Preview => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    app.preview = None;
                    app.mode = Mode::List;
                }
                KeyCode::Char('j') | KeyCode::Down => app.preview_scroll += 1,
                KeyCode::Char('k') | KeyCode::Up => {
                    app.preview_scroll = app.preview_scroll.saturating_sub(1)
                }
                KeyCode::Char('d') | KeyCode::PageDown => app.preview_scroll += 10,
                KeyCode::Char('u') | KeyCode::PageUp => {
                    app.preview_scroll = app.preview_scroll.saturating_sub(10)
                }
                KeyCode::Char('g') | KeyCode::Home => app.preview_scroll = 0,
                KeyCode::Char('G') | KeyCode::End => app.preview_scroll = usize::MAX / 2,
                _ => {}
            }
            true
        }
    }
}

/// The recovery input: the phrase, masked, typed or pasted; Enter
/// recovers this account in place, Esc cancels.
///
/// It is checked against the current account first: a phrase of another
/// account would overwrite this store, so it is refused before anything
/// is written ("start it with --recover --store DIR"). On a match the
/// client is rebuilt from the phrase and this session keeps the root
/// key, so the next root-signed action needs no restart.
fn handle_recover(app: &mut App, key: KeyEvent) -> bool {
    use zeroize::Zeroize;
    const N: usize = 24;
    let cancel = |app: &mut App| {
        for w in app.recover_words.iter_mut() {
            w.zeroize();
        }
        app.recover_words = vec![String::new(); N];
        app.recover_box = 0;
        app.mode = Mode::List;
    };
    let advance = |app: &mut App| {
        if app.recover_box + 1 < N {
            app.recover_box += 1;
        }
    };
    match key.code {
        KeyCode::Esc => {
            cancel(app);
            app.set_status("recovery cancelled");
        }
        KeyCode::Left => app.recover_box = app.recover_box.saturating_sub(1),
        KeyCode::Right => app.recover_box = (app.recover_box + 1).min(N - 1),
        KeyCode::Up => app.recover_box = app.recover_box.saturating_sub(4),
        KeyCode::Down => app.recover_box = (app.recover_box + 4).min(N - 1),
        KeyCode::Tab | KeyCode::Char(' ') => advance(app),
        KeyCode::Backspace => {
            if app.recover_words[app.recover_box].is_empty() && app.recover_box > 0 {
                app.recover_box -= 1;
                app.recover_words[app.recover_box].clear();
            } else {
                app.recover_words[app.recover_box].pop();
            }
        }
        KeyCode::Char(c) if c.is_ascii_alphabetic() => {
            app.recover_words[app.recover_box].push(c.to_ascii_lowercase());
        }
        KeyCode::Enter => {
            let full = app.recover_words.iter().all(|w| !w.is_empty());
            if !full && app.recover_box < N - 1 {
                advance(app);
                return true;
            }
            let mut phrase = app.recover_words.join(" ");
            cancel(app);
            recover_from_phrase(app, &phrase);
            phrase.zeroize();
        }
        _ => {}
    }
    true
}

/// Takes an entered phrase: if it is this account's, the root key is kept
/// for the session (nothing is rebuilt or written); otherwise it is
/// refused, since recovering another account would overwrite this store.
fn recover_from_phrase(app: &mut App, phrase: &str) {
    let typed = phrase.trim().to_string();
    match stillpost_client::RootAuthority::from_phrase(&typed) {
        Ok(authority) => {
            let id = stillpost_client::protocol::crypto::account_id(&authority.public());
            let current = app.client.lock().expect("client lock").account_id().ok();
            match id {
                Ok(id) if Some(id) == current => {
                    app.authority = Some(authority);
                    // The phrase just entered is held for the session, as
                    // :account new holds one, so :recovery can show it,
                    // copy it (c) or save it encrypted (s). It is never
                    // written anywhere by itself.
                    app.held_phrase = Some(typed);
                    app.set_status("root key in hand: :recovery shows the phrase (c copy, s save)");
                }
                Ok(_) => app.show_notice(
                    "that phrase is for another account: start it with --recover --store DIR",
                ),
                Err(e) => app.show_notice(format!("{e}")),
            }
        }
        Err(e) => app.set_status(format!("that is not a recovery phrase: {e}")),
    }
}

/// The passphrase for an encrypted phrase file: Enter seals the held
/// phrase to `pending_path` (or opens it, when `pending_open`), Esc
/// cancels. The container is the drafts' password construction
/// (`pamp::crypto::backup_seal`: Argon2id, then AES-256-GCM).
fn handle_passphrase(app: &mut App, key: KeyEvent) -> bool {
    use zeroize::Zeroize;
    match key.code {
        KeyCode::Esc => {
            app.input.zeroize();
            app.input.clear();
            app.pending_path = None;
            app.mode = Mode::List;
        }
        KeyCode::Backspace => {
            app.input.pop();
        }
        KeyCode::Char(c) => app.input.push(c),
        KeyCode::Enter => {
            let mut pass = std::mem::take(&mut app.input);
            let Some(path) = app.pending_path.take() else {
                app.mode = Mode::List;
                return true;
            };
            let open = app.pending_open;
            let held = app.held_phrase.clone().unwrap_or_default();
            let r: Result<Option<String>, String> = (|| {
                use stillpost_client::protocol::crypto;
                if open {
                    let raw = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let container = stillpost_client::protocol::BackupContainer::from_value(
                        &stillpost_client::protocol::cbor::decode(&raw)
                            .map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| e.to_string())?;
                    let plain =
                        crypto::backup_open(&container, &pass).map_err(|e| e.to_string())?;
                    Ok(Some(String::from_utf8_lossy(&plain).into_owned()))
                } else {
                    let container =
                        crypto::backup_seal(held.as_bytes(), &pass).map_err(|e| e.to_string())?;
                    let raw = stillpost_client::protocol::cbor::encode(&container.to_value())
                        .map_err(|e| e.to_string())?;
                    let mut opts = std::fs::OpenOptions::new();
                    opts.write(true).create(true).truncate(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        opts.mode(0o600);
                    }
                    use std::io::Write;
                    opts.open(&path)
                        .and_then(|mut f| f.write_all(&raw))
                        .map_err(|e| e.to_string())?;
                    Ok(None)
                }
            })();
            pass.zeroize();
            app.mode = Mode::List;
            match r {
                Ok(Some(phrase)) => {
                    app.held_phrase = Some(phrase);
                    app.mode = Mode::Phrase;
                }
                Ok(None) => app.show_notice(format!(
                    "saved, encrypted, to {path}: :recovery open {path} reads it back"
                )),
                Err(e) => app.show_notice(format!(
                    "could not {}{e}",
                    if open { "open: " } else { "save: " }
                )),
            }
        }
        _ => {}
    }
    true
}

/// Saves the local profile beside the account (it is published
/// nowhere yet: -00 has no profile content type).
fn save_profile(app: &App) {
    let path = app.config.storage.join("tui-profile");
    let text = format!("name {}\nabout {}\n", app.profile_name, app.profile_about);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, text) {
        let _ = e;
    }
}

/// Puts text on the system clipboard through the platform tool.
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    use std::io::Write;
    let tools: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    };
    for (cmd, args) in tools {
        if let Ok(mut child) = std::process::Command::new(cmd)
            .args(*args)
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(stdin) = child.stdin.as_mut() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return Ok(());
        }
    }
    Err("no clipboard tool (pbcopy, wl-copy, xclip or xsel)".into())
}

/// The account menu: j/k select, Enter switches this session to the
/// account, `d` makes it the launch default, `n` starts a new one (the
/// command line opens pre-filled), Esc closes.
fn handle_accounts(app: &mut App, key: KeyEvent) -> bool {
    let names = account_names(app);
    if names.is_empty() {
        app.mode = Mode::List;
        return true;
    }
    app.accounts_sel = app.accounts_sel.min(names.len() - 1);
    let selected = names[app.accounts_sel].clone();
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => app.mode = Mode::List,
        KeyCode::Char('j') | KeyCode::Down => {
            app.accounts_sel = (app.accounts_sel + 1) % names.len()
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.accounts_sel = (app.accounts_sel + names.len() - 1) % names.len()
        }
        KeyCode::Enter => {
            app.mode = Mode::List;
            switch_account(app, &selected);
        }
        KeyCode::Char('d') => {
            app.global_settings.default_account = selected;
            match app.global_settings.save(&app.global_path) {
                Ok(()) => app.set_status("the default account for a launch is set"),
                Err(e) => app.show_notice(format!("could not save: {e}")),
            }
        }
        KeyCode::Char('n') => {
            app.mode = Mode::Command;
            app.input = "account new ".into();
            refresh_suggestions(app);
        }
        _ => {}
    }
    true
}

/// Switches this session to an account by name (nothing is written, so
/// another terminal on the same store keeps its own).
pub fn switch_account(app: &mut App, name: &str) {
    let dir = if name == "main" {
        app.accounts_root.clone()
    } else {
        app.accounts_root.join("accounts").join(name)
    };
    // The root key of the account being left stays in memory for this
    // session, and a return to it finds it again (never written).
    if let Some(held) = app.authority.take() {
        app.authorities.insert(app.active_account.clone(), held);
    }
    // A client left this session is reused (instant); otherwise it is
    // opened from the store (which may touch the native key store).
    let fresh = match app.account_clients.remove(name) {
        Some(c) => c,
        None => {
            if !dir.join("client.json").exists() {
                app.show_notice(format!(
                    "no account {name} in {}",
                    app.accounts_root.display()
                ));
                return;
            }
            match stillpost_client::Client::open(stillpost_client::Config::new(&dir, "terminal")) {
                Ok(c) => c,
                Err(e) => {
                    app.show_notice(format!("could not open {name}: {e}"));
                    return;
                }
            }
        }
    };
    // The swap waits for the poller if it holds the client right now:
    // the UI keeps running, and the switch lands on the next tick.
    let mut fresh = Some(fresh);
    let swapped: Option<stillpost_client::Client> = match app.client.try_lock() {
        Ok(mut guard) => Some(std::mem::replace(&mut *guard, fresh.take().unwrap())),
        Err(_) => None,
    };
    match swapped {
        Some(old) => {
            app.account_clients.insert(app.active_account.clone(), old);
            app.config.storage = dir;
            app.active_account = name.to_string();
            app.authority = app.authorities.remove(name);
            app.held_phrase = None;
            app.open = None;
            app.selected = 0;
            app.logs.clear();
            app.peers_cache.clear();
            app.mode = Mode::List;
            // Polls from the account just left are dropped, and the title
            // follows the account.
            app.generation
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            app.title_dirty = true;
            app.pending_switch = None;
            app.set_status(format!("switched to {name} (this session only)"));
        }
        None => {
            app.account_clients.insert(name.to_string(), fresh.unwrap());
            app.pending_switch = Some(name.to_string());
            app.set_status(format!("switching to {name} when the poll finishes..."));
        }
    }
}

/// Every account a launch could open: "main" (the store itself) and the
/// directories under accounts/ that hold a client store.
pub fn account_names(app: &App) -> Vec<String> {
    let mut names = Vec::new();
    if app.accounts_root.join("client.json").exists() {
        names.push("main".to_string());
    }
    if let Ok(rd) = std::fs::read_dir(app.accounts_root.join("accounts")) {
        for e in rd.flatten() {
            if e.path().join("client.json").exists() {
                names.push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    names
}

/// The settings overlay: `j`/`k` select, Enter cycles the value, Esc or
/// `q` closes, and every change is written back. The first rows are the
/// account's own settings (in its store); the last is the store-wide
/// default account.
fn handle_settings(app: &mut App, key: KeyEvent) -> bool {
    let rows = app.settings.lock().expect("settings lock").rows().len() + 1;
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => app.mode = Mode::List,
        KeyCode::Char('j') | KeyCode::Down => {
            app.settings_selected = (app.settings_selected + 1) % rows;
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.settings_selected = (app.settings_selected + rows - 1) % rows;
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            if app.settings_selected == rows - 1 {
                // The default account: cycle through the ones present.
                let names = account_names(app);
                if !names.is_empty() {
                    let i = names
                        .iter()
                        .position(|n| *n == app.global_settings.default_account)
                        .map(|i| (i + 1) % names.len())
                        .unwrap_or(0);
                    app.global_settings.default_account = names[i].clone();
                    let _ = app.global_settings.save(&app.global_path);
                }
                return true;
            }
            let mut settings = app.settings.lock().expect("settings lock");
            settings.cycle(app.settings_selected);
            let _ = settings.save(&app.settings_path);
        }
        _ => {}
    }
    true
}

/// The trust prompt for a looked-up home: `r` trusts and registers, `t`
/// trusts only, `n` or Esc cancels.
fn handle_confirm_home(app: &mut App, key: KeyEvent) -> bool {
    let Some((found, registered)) = app.pending_home.clone() else {
        app.mode = Mode::List;
        return true;
    };
    let register = match key.code {
        KeyCode::Char('r') if !registered => true,
        KeyCode::Char('t') => false,
        KeyCode::Char('n') | KeyCode::Esc => {
            app.pending_home = None;
            app.notice = None;
            app.mode = Mode::List;
            app.set_status("home not added");
            return true;
        }
        _ => return true,
    };
    app.pending_home = None;
    app.notice = None;
    app.mode = Mode::List;
    let mut c = app.client.lock().expect("client lock");
    let trusted = crate::homes::trust(&mut c, &found);
    drop(c);
    match trusted {
        Ok(place) => {
            app.set_status(format!("trusted {} as home {}", found.url, place + 1));
            if register {
                publish(app);
            }
        }
        Err(e) => app.show_notice(format!("could not add {}: {e}", found.url)),
    }
    true
}

/// The account's first home, or a notice saying there is none.
fn first_home(app: &mut App) -> Option<String> {
    let home = app
        .client
        .lock()
        .expect("client lock")
        .primary_home()
        .map(str::to_string);
    if home.is_none() {
        app.show_notice("this account has no homes yet: :home add ADDRESS");
    }
    home
}

/// Publishes the account's record over all its homes (needs the root
/// authority, held only in a session begun with --new or --recover).
fn publish(app: &mut App) {
    // The root key signs it when this session holds it (--recover); a
    // current device signs otherwise.
    let authority = app.authority.as_ref();
    let mut c = app.client.lock().expect("client lock");
    let outcome = crate::homes::publish(&mut c, authority);
    drop(c);
    match outcome {
        Ok(n) => app.set_status(format!("record published at {n} home(s)")),
        Err(e) => app.show_notice(format!("publish refused: {e}")),
    }
}

fn handle_browse(app: &mut App, key: KeyEvent, wake: &Arc<AtomicBool>) -> bool {
    match key.code {
        KeyCode::Char('q') => return false,
        KeyCode::Char('j') | KeyCode::Down => {
            app.move_selection(1);
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.move_selection(-1);
        }
        KeyCode::Char('g') => app.selected = 0,
        KeyCode::Char('G') => {
            let n = app.peers().len();
            if n > 0 {
                app.selected = n - 1;
            }
        }
        KeyCode::Tab => {
            app.pane = match app.pane {
                Pane::Contacts => Pane::Log,
                Pane::Log => Pane::Contacts,
            };
        }
        KeyCode::Enter => {
            if app.pane == Pane::Contacts {
                app.open_selected();
            }
        }
        KeyCode::Char('i') | KeyCode::Char('a') => app.start_compose(),
        KeyCode::Esc => app.back(),
        KeyCode::Char('r') => {
            wake.store(true, Ordering::Relaxed);
            app.busy_frames = 12;
            app.set_status("refresh requested");
        }
        KeyCode::Char(':') => {
            app.input.clear();
            app.mode = Mode::Command;
        }
        _ => {}
    }
    true
}

fn send_first_message(app: &mut App, text: &str) {
    let peer_hex = match &app.open {
        Some(p) => p.clone(),
        None => {
            app.show_notice("no peer selected");
            return;
        }
    };
    let peer = match codes::peer_id(&peer_hex) {
        Some(p) => p,
        None => {
            app.show_notice("bad peer id in state");
            return;
        }
    };
    let Some(relay) = first_home(app) else {
        return;
    };
    let mut c = app.client.lock().expect("client lock");
    let transport = HttpTransport::new(&relay);
    // Through onion hops when configured: no receipt comes back (onion
    // draft, "Acknowledgements"), so the status says so.
    let outcome = c.peer_deposit_capability(&peer).and_then(|cap| {
        if app.hops.is_empty() {
            c.send_text(&peer, text, &transport, &cap)
                .map(|ack| format!("sent, seq {}", ack.seq))
        } else {
            c.send_onion(&peer, text, &app.hops, &cap)
                .map(|()| format!("sent through {} hop(s), no receipt", app.hops.len()))
        }
    });
    match outcome {
        Ok(status) => {
            drop(c);
            app.log(&peer_hex, false, text);
            app.set_status(status);
        }
        Err(e) => {
            drop(c);
            app.show_notice(format!("send refused: {e}"));
        }
    }
}

fn handle_compose(app: &mut App, key: KeyEvent, _wake: &Arc<AtomicBool>) -> bool {
    match key.code {
        KeyCode::Esc => app.back(),
        KeyCode::Enter => {
            let text = std::mem::take(&mut app.input);
            if text.trim().is_empty() {
                app.back();
                return true;
            }
            send_first_message(app, &text);
            app.back();
        }
        KeyCode::Backspace => app.input_backspace(),
        KeyCode::Char(c) => app.input_char(c),
        _ => {}
    }
    true
}

fn handle_paste(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.mode = Mode::List;
            app.input.clear();
        }
        KeyCode::Enter => {
            let paste = std::mem::take(&mut app.input);
            let code = match codes::parse_contact_code(&paste) {
                Some(c) => c,
                None => {
                    app.show_notice("not a contact code (128 hex characters)");
                    return true;
                }
            };
            let Some(relay) = first_home(app) else {
                return true;
            };
            let mut c = app.client.lock().expect("client lock");
            let transport = HttpTransport::new(&relay);
            let outcome = c.first_contact(&code, "(first contact from the terminal)", &transport);
            match outcome {
                Ok((found, ack)) => {
                    let peer = found.record.account_id;
                    let peer_hex: String = peer.iter().map(|b| format!("{b:02x}")).collect();
                    c.add_contact(Contact {
                        account_id: peer_hex.clone(),
                        name: "(new)".into(),
                        verified: false,
                    })
                    .ok();
                    drop(c);
                    if ack.is_some() {
                        app.log(&peer_hex, true, "(first contact sent)");
                        app.show_notice(format!("first contact sent to {peer_hex}"));
                    } else {
                        app.log(&peer_hex, true, "(already connected)");
                        app.show_notice(format!(
                            "{peer_hex} is already connected: added to your contacts"
                        ));
                    }
                    app.selected = app
                        .peers()
                        .iter()
                        .position(|(id, _)| *id == peer_hex)
                        .unwrap_or(0);
                }
                Err(e) => {
                    drop(c);
                    let text = e.to_string();
                    // The commonest failure by far: the code is right but
                    // its account never published a record at this home,
                    // so the log has nothing to resolve. Say that, not
                    // just the relay's not_found.
                    if text.contains("not_found") || text.contains("not found") {
                        app.show_notice(
                            "that account has no published record at your home yet.\n\nThe account whose code you pasted must add a home and :publish first (and it must be the same home you use). :code on that device only builds the code locally; it does not publish it.",
                        );
                    } else {
                        app.show_notice(format!("first contact refused: {e}"));
                    }
                }
            }
        }
        KeyCode::Backspace => app.input_backspace(),
        KeyCode::Char(ch) => app.input_char(ch),
        _ => {}
    }
    true
}

fn handle_command(app: &mut App, key: KeyEvent, wake: &Arc<AtomicBool>) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.input.clear();
            app.mode = Mode::List;
        }
        KeyCode::Enter => {
            let line = std::mem::take(&mut app.input);
            app.mode = Mode::List;
            return run_command(app, &line, wake);
        }
        KeyCode::Backspace => {
            app.input_backspace();
            refresh_suggestions(app);
        }
        KeyCode::Tab => complete(app),
        KeyCode::Up | KeyCode::Down => cycle_suggestion(app, key.code == KeyCode::Down),
        KeyCode::Char(c) => {
            app.input_char(c);
            refresh_suggestions(app);
        }
        _ => {}
    }
    true
}

/// One command of the `:` line: the name, its subcommands, and what it
/// does. This table is the single source of truth: the dispatcher refuses
/// a name it does not hold, completion and the menu are built from it,
/// and `:help` is generated from it. Adding a command means adding a row
/// (and its arm).
pub struct Command {
    pub name: &'static str,
    pub subs: &'static [&'static str],
    pub about: &'static str,
}

pub const COMMANDS: &[Command] = &[
    Command {
        name: "q",
        subs: &[],
        about: "quit",
    },
    Command {
        name: "quit",
        subs: &[],
        about: "quit",
    },
    Command {
        name: "exit",
        subs: &[],
        about: "quit",
    },
    Command {
        name: "add",
        subs: &[],
        about: "paste a contact code",
    },
    Command {
        name: "code",
        subs: &[],
        about: "this account's code as Stillcode art (c copies)",
    },
    Command {
        name: "mycode",
        subs: &[],
        about: "alias of :code",
    },
    Command {
        name: "publish",
        subs: &[],
        about: "publish this account's record to its homes",
    },
    Command {
        name: "accounts",
        subs: &[],
        about: "the account menu (switch, default, new)",
    },
    Command {
        name: "account",
        subs: &["new"],
        about: "switch this session, or make a new one",
    },
    Command {
        name: "view",
        subs: &[],
        about: "preview a file (image, video, PDF, text...)",
    },
    Command {
        name: "attach",
        subs: &[],
        about: "send a file to the open conversation",
    },
    Command {
        name: "save",
        subs: &[],
        about: "save an attachment of the conversation",
    },
    Command {
        name: "update",
        subs: &["apply", "check", "local"],
        about: "update to a signed release, keeping the session",
    },
    Command {
        name: "settings",
        subs: &["canary", "pair_history", "default_account"],
        about: "the settings menu",
    },
    Command {
        name: "canary",
        subs: &["on", "off"],
        about: "check homes' canaries, or ignore them",
    },
    Command {
        name: "pair",
        subs: &["accept"],
        about: "pair another device",
    },
    Command {
        name: "homes",
        subs: &[],
        about: "list the homes",
    },
    Command {
        name: "home",
        subs: &["add", "remove"],
        about: "add or remove a home",
    },
    Command {
        name: "names",
        subs: &[],
        about: "name a peer: :names HEX-PREFIX NAME",
    },
    Command {
        name: "lora",
        subs: &[],
        about: "send over the LoRa link (--lora)",
    },
    Command {
        name: "file",
        subs: &["write", "read", "first"],
        about: "hand a message over as an envelope file",
    },
    Command {
        name: "report",
        subs: &[],
        about: "report the last received message to its sender",
    },
    Command {
        name: "revoke",
        subs: &["lost", "compromised"],
        about: "retire a device, or revoke it as compromised",
    },
    Command {
        name: "devices",
        subs: &[],
        about: "list this account's devices",
    },
    Command {
        name: "recovery",
        subs: &["save", "open", "enter", "copy"],
        about: "your phrase: show, copy, save encrypted, open, or enter it",
    },
    Command {
        name: "backup",
        subs: &[],
        about: "write an encrypted backup: :backup PASSWORD PATH",
    },
    Command {
        name: "help",
        subs: &[],
        about: "this list",
    },
];

/// The candidates for the last word of the command line: command
/// names at the start, subcommands after a command, accounts after
/// `:account`. Returns (head, word, candidates).
fn candidates(line: &str) -> (String, String, Vec<String>) {
    let (head, word) = match line.rfind(char::is_whitespace) {
        Some(i) => (line[..=i].to_string(), line[i + 1..].to_string()),
        None => (String::new(), line.to_string()),
    };
    let mut words = head.split_whitespace();
    let first = words.next().unwrap_or("");
    let second_seen = words.next().is_some();
    let out: Vec<String> = match COMMANDS.iter().find(|c| c.name == first) {
        None if first.is_empty() => COMMANDS
            .iter()
            .map(|c| c.name.to_string())
            .filter(|c| c.starts_with(&word))
            .collect(),
        None => Vec::new(),
        Some(c) if first == "account" && second_seen => {
            let _ = c;
            Vec::new()
        }
        Some(c) => c
            .subs
            .iter()
            .map(|c| c.to_string())
            .filter(|c| c.starts_with(&word))
            .collect(),
    };
    (head, word, out)
}

/// Recomputes the suggestion list after an edit (the live menu under
/// the command line).
fn refresh_suggestions(app: &mut App) {
    let mut list = candidates(&app.input).2;
    // `:account <word>` completes the accounts themselves (and `new`).
    if let Some(rest) = app.input.strip_prefix("account ") {
        if !rest.trim_end().contains(' ') {
            let word = rest;
            let mut names = account_names(app);
            names.push("new".into());
            list = names.into_iter().filter(|n| n.starts_with(word)).collect();
        }
    }
    app.suggestions = list;
    app.suggestion_sel = 0;
}

/// TAB completion: one candidate replaces the word, several extend it
/// to their common prefix and all are listed.
fn complete(app: &mut App) {
    refresh_suggestions(app);
    let (head, word, list) = candidates(&app.input);
    match list.len() {
        0 => {}
        1 => app.input = format!("{head}{}", list[0]),
        _ => {
            let prefix = list.iter().fold(list[0].clone(), |acc, c| {
                acc.chars()
                    .zip(c.chars())
                    .take_while(|(a, b)| a == b)
                    .map(|(a, _)| a)
                    .collect()
            });
            if prefix.len() > word.len() {
                app.input = format!("{head}{prefix}");
            }
            app.set_status(list.join("  "));
        }
    }
}

/// Up/Down: move through the suggestions, putting the selected one in
/// the line (a menu without leaving the command line).
fn cycle_suggestion(app: &mut App, down: bool) {
    if app.suggestions.is_empty() {
        refresh_suggestions(app);
    }
    let n = app.suggestions.len();
    if n == 0 {
        return;
    }
    app.suggestion_sel = if down {
        (app.suggestion_sel + 1) % n
    } else {
        (app.suggestion_sel + n - 1) % n
    };
    let head = match app.input.rfind(char::is_whitespace) {
        Some(i) => app.input[..=i].to_string(),
        None => String::new(),
    };
    app.input = format!("{head}{}", app.suggestions[app.suggestion_sel]);
}

fn run_command(app: &mut App, line: &str, _wake: &Arc<AtomicBool>) -> bool {
    let mut parts = line.trim().split_whitespace();
    let cmd = parts.next().unwrap_or("");
    let args: Vec<String> = parts.map(str::to_string).collect();
    if cmd.is_empty() {
        return true;
    }
    // The table is the gate: a name it does not hold cannot be dispatched,
    // so completion can never offer a command that does not exist, and a
    // command cannot exist without a row.
    if !COMMANDS.iter().any(|c| c.name == cmd) {
        app.show_notice(format!("no command {cmd}: :help lists them, Tab completes"));
        return true;
    }
    match cmd {
        "q" | "quit" | "exit" => return false,
        "add" => {
            app.input.clear();
            app.mode = Mode::Paste;
            app.set_status("paste the contact code (128 hex characters), Enter to send");
        }
        "code" | "mycode" => {
            // The profile shows the contact code, which needs a
            // published record: say so rather than show nothing.
            let code = app.client.lock().expect("client lock").contact_code();
            match code {
                Ok(_) => app.mode = Mode::Profile,
                Err(e) => app.show_notice(format!(
                    "no contact code yet ({e}): add a home with :home add ADDRESS and :publish"
                )),
            }
        }
        "publish" => publish(app),
        "view" => {
            // A file, previewed the way a file manager does: images inline
            // with the terminal's graphics protocol, video and PDF as a
            // rendered frame, Markdown styled, code highlighted.
            let Some(path) = args.first() else {
                app.show_notice(":view PATH");
                return true;
            };
            let mut picker = app.picker.take();
            let made = crate::preview::make(std::path::Path::new(path), &mut picker);
            app.picker = picker;
            match made {
                Ok(p) => {
                    app.preview = Some(p);
                    app.preview_scroll = 0;
                    app.preview_title = path.clone();
                    app.mode = Mode::Preview;
                    app.set_status(format!("{path}: j/k scrolls, Esc closes"));
                }
                Err(e) => app.show_notice(format!("view failed: {e}")),
            }
        }
        "accounts" => {
            // The account menu: every account under the store.
            app.accounts_sel = 0;
            app.mode = Mode::Accounts;
        }
        "account" => {
            // Session-only by design: nothing is written, so another
            // terminal on the same store stays where it was.
            let Some(name) = args.first().cloned() else {
                app.show_notice(":account NAME  |  :account new NAME  (:accounts lists them)");
                return true;
            };
            if name == "new" {
                // A new account beside the others. Its phrase is shown
                // once, here, and stored nowhere (devices draft: a client
                // MUST NOT store it, screenshot it, or copy it).
                let Some(new_name) = args.get(1).cloned() else {
                    app.show_notice(":account new NAME");
                    return true;
                };
                let dir = app.accounts_root.join("accounts").join(&new_name);
                if dir.join("client.json").exists() {
                    app.show_notice(format!(
                        "account {new_name} exists: :account {new_name} opens it"
                    ));
                    return true;
                }
                let made =
                    stillpost_client::RootAuthority::generate().and_then(|(authority, phrase)| {
                        stillpost_client::Client::join(
                            stillpost_client::Config::new(&dir, "terminal"),
                            &authority,
                        )
                        .map(|c| (c, authority, phrase))
                    });
                match made {
                    Ok((fresh, authority, phrase)) => {
                        // The current account's root key stays for this
                        // session, if it had one.
                        if let Some(held) = app.authority.take() {
                            app.authorities.insert(app.active_account.clone(), held);
                        }
                        *app.client.lock().expect("client lock") = fresh;
                        app.config.storage = dir;
                        app.active_account = new_name.clone();
                        app.authority = Some(authority);
                        app.open = None;
                        app.selected = 0;
                        app.logs.clear();
                        app.peers_cache.clear();
                        app.mode = Mode::List;
                        app.generation
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        app.title_dirty = true;
                        app.held_phrase = Some(phrase);
                        // The proper view: 4 words a row, numbered, with c
                        // (copy) and s (save encrypted) - and the warning.
                        app.mode = Mode::Phrase;
                        app.set_status(format!(
                            "ACCOUNT {new_name} MADE · c copy · s save encrypted · Esc closes"
                        ));
                    }
                    Err(e) => app.show_notice(format!("could not make {new_name}: {e}")),
                }
                return true;
            }
            let dir = if name == "main" {
                app.accounts_root.clone()
            } else {
                app.accounts_root.join("accounts").join(&name)
            };
            if !dir.join("client.json").exists() {
                app.show_notice(format!(
                    "no account {name} in {}: start stillpost-tui with --store {} (it opens onboarding) to make one",
                    app.accounts_root.display(),
                    dir.display()
                ));
                return true;
            }
            switch_account(app, &name);
        }
        "profile" => {
            // The profile view, and its local metadata. Publishing a
            // profile needs a content type -00 does not define: pinned
            // for -01.
            match (args.first().map(String::as_str), args.len()) {
                (None, _) => app.mode = Mode::Profile,
                (Some("name"), n) if n > 1 => {
                    app.profile_name = args[1..].join(" ");
                    save_profile(app);
                    app.set_status("profile name saved on this device");
                }
                (Some("about"), n) if n > 1 => {
                    app.profile_about = args[1..].join(" ");
                    save_profile(app);
                    app.set_status("profile line saved on this device");
                }
                _ => app.show_notice(":profile  |  :profile name TEXT  |  :profile about TEXT"),
            }
        }
        "update" => {
            // :update local PATH restarts into a binary you built: the file
            // is the user's own choice, so there is nothing to verify.
            if args.first().map(String::as_str) == Some("local") {
                let Some(path) = args.get(1).cloned() else {
                    app.show_notice(":update local PATH (a built stillpost-tui)");
                    return true;
                };
                let path = std::path::PathBuf::from(path);
                if !path.is_file() {
                    app.show_notice(format!("{}: no such file", path.display()));
                    return true;
                }
                let session = session_of(app);
                if let Err(e) = session.save(&app.config.storage) {
                    app.show_notice(format!("could not save the session: {e}"));
                    return true;
                }
                let handoff = handoff_of(app);
                let args = restart_args(app);
                match crate::update::hand_off(&path, &handoff, &args) {
                    // The child owns the terminal now: no restore, no save.
                    Ok(()) => std::process::exit(0),
                    Err(e) => {
                        let _ = std::fs::remove_file(crate::update::SessionFile::path(
                            &app.config.storage,
                        ));
                        app.show_notice(format!("update failed: {e}"));
                    }
                }
                return true;
            }
            // :update checks; :update apply verifies and restarts into it.
            let release = match crate::update::fetch_latest() {
                Ok(r) => r,
                Err(e) => {
                    app.show_notice(format!("update check failed: {e}"));
                    return true;
                }
            };
            if !crate::update::is_newer(&release.tag, env!("CARGO_PKG_VERSION")) {
                app.set_status(format!(
                    "up to date: v{} is the latest",
                    env!("CARGO_PKG_VERSION")
                ));
                return true;
            }
            app.update_available = Some(release.tag.clone());
            if args.first().map(String::as_str) != Some("apply") {
                app.show_notice(format!(
                    "{} is available (you run v{}). :update apply downloads it, checks its signature and restarts into it, keeping this session.",
                    release.tag,
                    env!("CARGO_PKG_VERSION")
                ));
                return true;
            }
            let target = crate::update::target();
            let Some((bin, bundle)) = crate::update::assets_for(&release, &target) else {
                app.show_notice(format!("no release binary for {target}"));
                return true;
            };
            let dir = std::env::temp_dir().join(format!("stillpost-update-{}", std::process::id()));
            if let Err(e) = std::fs::create_dir_all(&dir) {
                app.show_notice(format!("update: {e}"));
                return true;
            }
            let bin_path = dir.join(&bin.name);
            let bundle_path = dir.join(&bundle.name);
            if let Err(e) = crate::update::download(&bin.url, &bin_path)
                .and_then(|()| crate::update::download(&bundle.url, &bundle_path))
            {
                app.show_notice(format!("update download failed: {e}"));
                return true;
            }
            // The signature is checked with cosign against the release
            // workflow's identity. Without cosign, nothing is applied.
            match crate::update::cosign_verify(&bin_path, &bundle_path).status() {
                Ok(st) if st.success() => {}
                Ok(st) => {
                    app.show_notice(format!(
                        "the release signature did not verify (cosign exit {}): not applied",
                        st.code().unwrap_or(-1)
                    ));
                    return true;
                }
                Err(e) => {
                    app.show_notice(format!(
                        "cosign is needed to verify the release ({e}): not applied"
                    ));
                    return true;
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755));
            }
            // The screen goes to the session file; the secrets go over
            // the pipe; nothing else is written.
            let session = session_of(app);
            if let Err(e) = session.save(&app.config.storage) {
                app.show_notice(format!("could not save the session: {e}"));
                return true;
            }
            let handoff = handoff_of(app);
            let args = restart_args(app);
            match crate::update::hand_off(&bin_path, &handoff, &args) {
                // The child owns the terminal now: no restore, no save.
                Ok(()) => std::process::exit(0),
                Err(e) => {
                    let _ =
                        std::fs::remove_file(crate::update::SessionFile::path(&app.config.storage));
                    app.show_notice(format!("update failed: {e}"));
                }
            }
        }
        "settings" => {
            if args.is_empty() {
                app.settings_selected = 0;
                app.mode = Mode::Settings;
            } else if matches!(args[0].as_str(), "default_account" | "default") {
                let name = args.get(1).cloned().unwrap_or_default();
                if account_names(app).contains(&name) {
                    app.global_settings.default_account = name.clone();
                    match app.global_settings.save(&app.global_path) {
                        Ok(()) => app.show_notice(format!("a launch now opens {name} by default")),
                        Err(e) => app.show_notice(format!(":settings {e}")),
                    }
                } else {
                    app.show_notice(format!("no account {name}: :accounts lists them"));
                }
                return true;
            } else {
                let mut settings = app.settings.lock().expect("settings lock");
                let r = settings.set(&args[0], &args[1..].join(" "));
                if r.is_ok() {
                    let _ = settings.save(&app.settings_path);
                }
                drop(settings);
                match r {
                    Ok(()) => app.show_notice(
                        ":settings saved (canary, pair_history; :settings alone shows them all)",
                    ),
                    Err(e) => app.show_notice(format!(":settings {e}")),
                }
            }
        }
        "canary" => {
            let value = args.first().map(String::as_str).unwrap_or("on");
            let (r, off) = {
                let mut settings = app.settings.lock().expect("settings lock");
                let r = settings.set("canary", value);
                if r.is_ok() {
                    let _ = settings.save(&app.settings_path);
                }
                (r, !settings.canary_checks)
            };
            match r {
                // Turning it off is a deliberate choice: say what it costs.
                Ok(()) if off => app.show_notice(
                    "canary checks OFF: a late or missing canary will not be flagged; a home that disclosed a seizure still is",
                ),
                Ok(()) => app.show_notice("canary checks ON"),
                Err(e) => app.show_notice(format!(":canary {e}")),
            }
        }
        "pair" => match args.first().map(String::as_str) {
            None => {
                // The existing device: offer a pairing code, shown with c
                // to copy it. Accepting signs the new device list with the
                // root key when this session holds it, and with this
                // device otherwise.
                let mut c = app.client.lock().expect("client lock");
                let offered = c.pair_offer();
                drop(c);
                match offered {
                    Ok(payload) => {
                        let hex: String = payload.iter().map(|b| format!("{b:02x}")).collect();
                        app.pair_code = Some(hex);
                        app.mode = Mode::Pair;
                    }
                    Err(e) => app.show_notice(format!("pairing refused: {e}")),
                }
            }
            Some("accept") => {
                // History for the new device: none (the draft's default),
                // the last 30 days, or all of it.
                let since = match args.get(1).map(String::as_str) {
                    // No argument: the :settings default (none unless changed).
                    None => match app.settings.lock().expect("settings lock").pair_history {
                        crate::settings::PairHistory::None => None,
                        crate::settings::PairHistory::Days30 => Some(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0)
                                .saturating_sub(30 * 86_400),
                        ),
                        crate::settings::PairHistory::All => Some(0),
                    },
                    Some("none") => None,
                    Some("30") => Some(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0)
                            .saturating_sub(30 * 86_400),
                    ),
                    Some("all") => Some(0),
                    Some(_) => {
                        app.show_notice(":pair accept [none|30|all]");
                        return true;
                    }
                };
                let Some(relay) = first_home(app) else {
                    return true;
                };
                let authority = app.authority.as_ref();
                let mut c = app.client.lock().expect("client lock");
                let accepted = c.pair_accept(authority, &HttpTransport::new(&relay));
                if let (Ok(id), Some(since)) = (&accepted, since) {
                    let _ = c.owe_history(id, since);
                }
                drop(c);
                match accepted {
                    Ok(id) => {
                        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
                        app.show_notice(format!("device {hex} added to this account"));
                    }
                    Err(e) => app.show_notice(format!("accept failed: {e}")),
                }
            }
            _ => app.show_notice(":pair  or  :pair accept [none|30|all]"),
        },
        "homes" => {
            let c = app.client.lock().expect("client lock");
            let list: Vec<String> = c.homes().to_vec();
            drop(c);
            if list.is_empty() {
                app.show_notice("this account has no homes yet: :home add ADDRESS");
            } else {
                let lines: Vec<String> = list
                    .iter()
                    .enumerate()
                    .map(|(i, h)| format!("{}. {h}", i + 1))
                    .collect();
                app.show_notice(lines.join("\n"));
            }
        }
        "home" => match (args.first().map(String::as_str), args.get(1)) {
            (Some("add"), Some(address)) => {
                let c = app.client.lock().expect("client lock");
                let looked = crate::homes::lookup(&c, address);
                let outcome = looked.map(|found| {
                    let registered = crate::homes::registered_at(&c, &found);
                    (found, registered)
                });
                drop(c);
                match outcome {
                    Ok((found, registered)) => {
                        let fp = crate::homes::fingerprint(&found.key);
                        let ask = if registered {
                            "This account is already registered there.\n\n  t  trust it\n  n  cancel"
                        } else {
                            "This account is not registered there.\n\n  r  trust it and register (publishes your record there)\n  t  trust it only\n  n  cancel"
                        };
                        app.notice = Some(format!(
                            "{}\nfingerprint {fp}\n\nCompare the fingerprint with the operator's before you trust it.\n{ask}",
                            found.url
                        ));
                        app.pending_home = Some((found, registered));
                        app.mode = Mode::ConfirmHome;
                    }
                    Err(e) => app.show_notice(e),
                }
            }
            (Some("remove"), Some(address)) => {
                let url = crate::homes::normalize(address).unwrap_or_default();
                let mut c = app.client.lock().expect("client lock");
                let present = c.homes().iter().any(|h| *h == url);
                let outcome = c.remove_home(&url);
                drop(c);
                match outcome {
                    Ok(()) if present => {
                        app.set_status(format!("removed {url}"));
                        if app.authority.is_some() {
                            publish(app);
                        }
                    }
                    Ok(()) => app.show_notice(format!("{url} is not one of this account's homes")),
                    Err(e) => app.show_notice(format!("remove failed: {e}")),
                }
            }
            _ => {
                app.show_notice(":home add ADDRESS  or  :home remove ADDRESS  (:homes lists them)")
            }
        },
        "names" => {
            if args.len() != 2 {
                app.show_notice(":names <peer hex prefix> <name>");
                return true;
            }
            let (prefix, name) = (args[0].clone(), args[1].clone());
            let peers = app.peers();
            let hits: Vec<String> = peers
                .iter()
                .filter(|(id, _)| id.starts_with(prefix.as_str()))
                .map(|(id, _)| id.clone())
                .collect();
            if hits.len() != 1 {
                app.show_notice(format!("{} peers match that prefix", hits.len()));
                return true;
            }
            let mut c = app.client.lock().expect("client lock");
            // Naming an unnamed session adds it to the contact list; a
            // peer that is already a contact is renamed.
            let renamed = if let Some(ct) = c.contacts.get_mut(&hits[0]) {
                ct.name = name.clone();
                true
            } else {
                c.add_contact(Contact {
                    account_id: hits[0].clone(),
                    name: name.clone(),
                    verified: false,
                })
                .is_ok()
            };
            drop(c);
            if renamed {
                app.set_status(format!("named {name}"));
            } else {
                app.show_notice(":names failed (store error)");
            }
        }
        "ble" => {
            // The BLE link: on/off, and a message to the open
            // conversation over it (no first contact: the session must
            // exist).
            match args.first().map(String::as_str) {
                Some("on") => {
                    if app.ble.is_some() {
                        app.set_status("BLE is already on");
                        return true;
                    }
                    match stillpost_client::ble_os::BtleplugRadio::open() {
                        Ok(radio) => {
                            app.ble = Some(std::sync::Arc::new(std::sync::Mutex::new(Some(radio))));
                            app.set_status("BLE on: scanning for contacts' hints");
                        }
                        Err(e) => app.show_notice(format!("BLE could not start: {e}")),
                    }
                }
                Some("off") => {
                    app.ble = None;
                    app.set_status("BLE off");
                }
                _ if !args.is_empty() => {
                    let Some(ble) = app.ble.clone() else {
                        app.show_notice("BLE is off: :ble on first");
                        return true;
                    };
                    let Some(peer_hex) = app.open.clone() else {
                        app.show_notice("open a conversation first");
                        return true;
                    };
                    let Some(peer) = codes::peer_id(&peer_hex) else {
                        return true;
                    };
                    let text = args.join(" ");
                    let mut b = ble.lock().expect("ble lock");
                    let Some(radio) = b.as_mut() else {
                        app.show_notice("BLE is off: :ble on first");
                        return true;
                    };
                    let mut c = app.client.lock().expect("client lock");
                    let r = c.send_ble_text(&peer, &text, radio);
                    drop(c);
                    drop(b);
                    match r {
                        Ok(_) => {
                            app.log(&peer_hex, false, &text);
                            app.set_status("sent over BLE");
                        }
                        Err(e) => app.show_notice(format!("BLE send failed: {e}")),
                    }
                }
                _ => {
                    app.show_notice(":ble on  |  :ble off  |  :ble TEXT (to the open conversation)")
                }
            }
        }
        "lora" => {
            // A message on the LoRa link (LoRa draft): sessions only, no
            // typing or read state, within the duty cycle.
            let Some(lora) = app.lora.clone() else {
                app.show_notice("no LoRa link: start with --lora PORT,FREQ_HZ,SF,BW_HZ");
                return true;
            };
            let Some(peer_hex) = app.open.clone() else {
                app.show_notice("open a conversation first");
                return true;
            };
            let Some(peer) = codes::peer_id(&peer_hex) else {
                return true;
            };
            if args.is_empty() {
                app.show_notice(":lora TEXT");
                return true;
            }
            let text = args.join(" ");
            let mut l = lora.lock().expect("lora lock");
            let mut c = app.client.lock().expect("client lock");
            let crate::poll::LoraState {
                radio, link, duty, ..
            } = &mut *l;
            let r = c.send_lora_text(&peer, &text, link, duty, radio.as_mut());
            let used = duty.used_seconds();
            drop(c);
            drop(l);
            match r {
                Ok(_) => {
                    app.log(&peer_hex, false, &text);
                    app.set_status(format!("sent on LoRa; {used:.1}s of airtime this hour"));
                }
                Err(e) => app.show_notice(format!("LoRa send failed: {e}")),
            }
        }
        "file" => {
            // Envelope files (envelope-file draft): a bearer with no home.
            //   :file write PATH TEXT...   the open conversation, as a file
            //   :file read PATH            take what a file holds for us
            //   :file first PATH CODE TEXT...  a first contact, as a file
            let sub = args.first().map(String::as_str);
            let path = args.get(1).map(std::path::PathBuf::from);
            match (sub, path) {
                (Some("write"), Some(path)) if args.len() > 2 => {
                    let Some(peer_hex) = app.open.clone() else {
                        app.show_notice("open a conversation first");
                        return true;
                    };
                    let Some(peer) = codes::peer_id(&peer_hex) else {
                        return true;
                    };
                    let text = args[2..].join(" ");
                    let mut c = app.client.lock().expect("client lock");
                    // Two dummy entries hide how many messages the file
                    // carries (envelope-file draft, "Shaping").
                    let r = c.write_message_file(&[peer], &text, &path, 2);
                    drop(c);
                    match r {
                        Ok(n) => {
                            app.log(&peer_hex, false, &text);
                            app.show_notice(format!(
                                "wrote {n} entr(ies) to {}: hand the file over",
                                path.display()
                            ))
                        }
                        Err(e) => app.show_notice(format!("file write failed: {e}")),
                    }
                }
                (Some("read"), Some(path)) => {
                    let mut c = app.client.lock().expect("client lock");
                    let r = c.read_message_file(&path);
                    drop(c);
                    match r {
                        Ok(got) => {
                            let n = got.len();
                            for (peer_hex, text) in got {
                                app.log(&peer_hex, true, &text);
                            }
                            // The file stays: deleting it is the user's
                            // decision (envelope-file draft).
                            app.show_notice(format!(
                                "{n} message(s) from {}; the file is left where it is",
                                path.display()
                            ))
                        }
                        Err(e) => app.show_notice(format!("file read failed: {e}")),
                    }
                }
                (Some("first"), Some(path)) if args.len() > 3 => {
                    let Some(code) = codes::parse_contact_code(&args[2]) else {
                        app.show_notice("that is not a contact code");
                        return true;
                    };
                    let text = args[3..].join(" ");
                    let Some(relay) = first_home(app) else {
                        return true;
                    };
                    let mut c = app.client.lock().expect("client lock");
                    // The record is looked up (and verified) through the
                    // log now; the message itself needs no home.
                    let r = c
                        .lookup(&code, &HttpTransport::new(&relay))
                        .and_then(|found| {
                            c.write_first_contact_file(&found.record, &code, &text, &path)
                        });
                    drop(c);
                    match r {
                        Ok(n) => app.show_notice(format!(
                            "wrote a first contact ({n} device(s)) to {}",
                            path.display()
                        )),
                        Err(e) => app.show_notice(format!("file first failed: {e}")),
                    }
                }
                _ => app.show_notice(
                    ":file write PATH TEXT  |  :file read PATH  |  :file first PATH CODE TEXT",
                ),
            }
        }
        "attach" => {
            // Content draft, "Attachment": the manifest goes over the
            // session, the sealed chunks to a file beside it, for the
            // same hand-off.
            let Some(path) = args.first() else {
                app.show_notice(":attach PATH [gzip]");
                return true;
            };
            let Some(peer_hex) = app.open.clone() else {
                app.show_notice("open a conversation first");
                return true;
            };
            let Some(peer) = codes::peer_id(&peer_hex) else {
                return true;
            };
            let Some(relay) = first_home(app) else {
                return true;
            };
            let gzip = args.get(1).map(String::as_str) == Some("gzip");
            let data = std::fs::read(path);
            let data = match data {
                Ok(d) => d,
                Err(e) => {
                    app.show_notice(format!("{path}: {e}"));
                    return true;
                }
            };
            let mime = mime_of(path);
            let mut c = app.client.lock().expect("client lock");
            let cap = c.peer_deposit_capability(&peer).unwrap_or([0u8; 32]);
            let sent =
                c.send_attachment(&peer, &data, mime, gzip, &HttpTransport::new(&relay), &cap);
            let outcome = sent.and_then(|hashes| {
                let dest = std::path::PathBuf::from(format!("{path}.chunks.pamp"));
                let n = c.write_chunk_file(&hashes, &dest)?;
                Ok((n, dest))
            });
            drop(c);
            match outcome {
                Ok((n, dest)) => {
                    app.log(&peer_hex, false, &format!("[attached {path}]"));
                    app.show_notice(format!(
                        "sent the attachment's manifest; hand over {} ({n} chunk(s))",
                        dest.display()
                    ))
                }
                Err(e) => app.show_notice(format!("attach failed: {e}")),
            }
        }
        "save" => {
            // The n-th attachment in the open conversation, opened from
            // the media store to a path.
            let (Some(n), Some(dest)) = (
                args.first().and_then(|a| a.parse::<usize>().ok()),
                args.get(1),
            ) else {
                app.show_notice(":save N PATH  (the Nth attachment in this conversation)");
                return true;
            };
            let Some(peer_hex) = app.open.clone() else {
                app.show_notice("open a conversation first");
                return true;
            };
            let Some(peer) = codes::peer_id(&peer_hex) else {
                return true;
            };
            let c = app.client.lock().expect("client lock");
            let r = c.save_attachment(&peer, n, std::path::Path::new(dest));
            drop(c);
            match r {
                Ok(size) => app.show_notice(format!("saved {size} B to {dest}")),
                Err(e) => app.show_notice(format!("save failed: {e}")),
            }
        }
        "recovery" => {
            // Show the phrase again when this session holds it (allowed
            // on an explicit request), copy it, or enter it in 24 boxes.
            match (args.first().map(String::as_str), &app.held_phrase) {
                (Some("copy"), Some(phrase)) => match copy_to_clipboard(phrase) {
                    Ok(()) => app.show_notice(
                        "copied to the clipboard. Paste it somewhere safe, then clear the clipboard.",
                    ),
                    Err(e) => app.show_notice(format!("could not copy: {e}")),
                },
                (Some("save"), Some(_)) => {
                    let Some(path) = args.get(1) else {
                        app.show_notice(":recovery save PATH");
                        return true;
                    };
                    app.pending_path = Some(path.clone());
                    app.pending_open = false;
                    app.input.clear();
                    app.mode = Mode::Passphrase;
                }
                (Some("open"), _) => {
                    let Some(path) = args.get(1) else {
                        app.show_notice(":recovery open PATH");
                        return true;
                    };
                    app.pending_path = Some(path.clone());
                    app.pending_open = true;
                    app.input.clear();
                    app.mode = Mode::Passphrase;
                }
                (_, Some(_)) => app.mode = Mode::Phrase,
                (Some("enter"), None) | (None, None) if app.authority.is_none() => {
                    app.recover_words = vec![String::new(); 24];
                    app.recover_box = 0;
                    app.mode = Mode::Recover;
                }
                (_, None) => app.show_notice(
                    "your root key is in hand for this session already (it is never stored), and the phrase itself is not held: :publish can sign with it, and :recovery enter asks for the phrase again.",
                ),
            }
        }
        "report" => {
            // Content draft, "Abuse reporting": the last message received
            // in the open conversation goes back, verbatim with its
            // franking tag, to the sender's own devices.
            let Some(peer_hex) = app.open.clone() else {
                app.show_notice("open a conversation first");
                return true;
            };
            let Some(relay) = first_home(app) else {
                return true;
            };
            let mut c = app.client.lock().expect("client lock");
            let last = c.messages.iter().rposition(|m| {
                m.peer == peer_hex && m.direction == "in" && !m.envelope_hash.is_empty()
            });
            let outcome = match last {
                Some(i) => c
                    .report_message(i, &HttpTransport::new(&relay))
                    .map(|_| "reported the last message to the account that sent it".to_string()),
                None => Ok("no received message to report here".to_string()),
            };
            drop(c);
            match outcome {
                Ok(s) => app.show_notice(s),
                Err(e) => app.show_notice(format!("report failed: {e}")),
            }
        }
        "revoke" if args.first().map(String::as_str) == Some("lost") => {
            // After a recovery that skipped its home step: revoke every
            // other device of the account (architecture draft, "Backup
            // and migration").
            if app.authority.is_none() {
                app.show_notice("only a session that recovered the account can do this");
                return true;
            }
            let Some(relay) = first_home(app) else {
                return true;
            };
            let authority = app.authority.as_ref().expect("checked above");
            let mut c = app.client.lock().expect("client lock");
            let r = c.recover_account(authority, &HttpTransport::new(&relay));
            drop(c);
            match r {
                Ok(n) => app.show_notice(format!(
                    "{n} earlier device(s) revoked; your contact code is new"
                )),
                Err(e) => app.show_notice(format!("revoke failed: {e}")),
            }
        }
        "revoke" => {
            // Core draft, "Revocation": retired (default) or compromised
            // (adds the remote-wipe request and rekeys every contact).
            let Some(id) = args.first().and_then(|h| {
                let b: Vec<u8> = (0..h.len())
                    .step_by(2)
                    .filter_map(|i| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()))
                    .collect();
                <[u8; 16]>::try_from(b).ok()
            }) else {
                app.show_notice(":revoke DEVICE-ID-HEX [compromised]  (:devices lists them)");
                return true;
            };
            let compromised = args.get(1).map(String::as_str) == Some("compromised");
            let Some(relay) = first_home(app) else {
                return true;
            };
            let authority = app.authority.as_ref();
            let mut c = app.client.lock().expect("client lock");
            let r = c.remove_device(&id, compromised, authority, &HttpTransport::new(&relay));
            drop(c);
            match r {
                Ok(()) => app.show_notice(if compromised {
                    "device revoked as compromised: wipe requested, every contact session rekeyed"
                } else {
                    "device retired"
                }),
                Err(e) => app.show_notice(format!("revoke failed: {e}")),
            }
        }
        "devices" => {
            let c = app.client.lock().expect("client lock");
            let lines: Vec<String> = c
                .my_locator_record()
                .map(|r| {
                    r.roster
                        .devices
                        .iter()
                        .map(|d| {
                            let id: String =
                                d.device_id.iter().map(|b| format!("{b:02x}")).collect();
                            let status = match d.status {
                                1 => "active",
                                2 => "retired",
                                _ => "revoked",
                            };
                            format!("{id}  {status}")
                        })
                        .collect()
                })
                .unwrap_or_default();
            drop(c);
            app.show_notice(format!("DEVICES\n\n{}", lines.join("\n")));
        }
        "backup" => {
            if args.len() != 2 {
                app.show_notice(":backup <password> <path>");
                return true;
            }
            let (password, path) = (args[0].clone(), args[1].clone());
            let c = app.client.lock().expect("client lock");
            let backup = c.backup(&password);
            drop(c);
            match backup {
                Ok(container) => match container.encode() {
                    Ok(bytes) => match std::fs::write(&path, bytes) {
                        Ok(()) => app.show_notice(format!("backup written to {path}")),
                        Err(e) => app.show_notice(format!("backup write failed: {e}")),
                    },
                    Err(e) => app.show_notice(format!("backup encode failed: {e}")),
                },
                Err(e) => app.show_notice(format!("backup failed: {e}")),
            }
        }
        "help" => {
            let mut lines = vec!["commands (Tab completes, Up/Down selects)".to_string()];
            for c in COMMANDS {
                let subs = if c.subs.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", c.subs.join("|"))
                };
                lines.push(format!("  :{}{subs}  {}", c.name, c.about));
            }
            app.show_notice(lines.join("\n"));
        }
        "" => {}
        other => app.show_notice(format!("unknown command :{other} (try :help)")),
    }
    true
}

/// A mime type from a file's extension, the common ones.
fn mime_of(path: &str) -> &'static str {
    let ext = std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" | "md" | "rs" | "py" | "go" | "c" | "h" => "text/plain",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_completes_by_prefix() {
        for cmd in COMMANDS.iter().map(|c| c.name) {
            let prefix = &cmd[..3.min(cmd.len())];
            let (_, _, list) = candidates(prefix);
            assert!(
                list.iter().any(|c| c == cmd),
                "{cmd} is missing from the completions of {prefix:?}: {list:?}"
            );
        }
        // Subcommands after a command.
        assert_eq!(candidates("pair ").2, vec!["accept"]);
        assert_eq!(candidates("file re").2, vec!["read"]);
        // Nothing after an unknown command.
        assert!(candidates("nope ").2.is_empty());
    }
}

/// The screen, for a restart: no secrets.
fn session_of(app: &App) -> crate::update::SessionFile {
    crate::update::SessionFile {
        active_account: app.active_account.clone(),
        open: app.open.clone(),
        selected: app.selected,
        pane: format!("{:?}", app.pane),
        logs: app
            .logs
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.iter().map(|e| (e.from_peer, e.text.clone())).collect(),
                )
            })
            .collect(),
    }
}

/// How to start the new process as this one: the same store and account
/// (and the storage choice, so a session started with --insecure-storage
/// stays that way).
fn restart_args(app: &App) -> Vec<String> {
    let mut args = vec![
        "--store".to_string(),
        app.accounts_root.display().to_string(),
        "--account".to_string(),
        app.active_account.clone(),
    ];
    if !app.config.secure_storage {
        args.push("--insecure-storage".into());
    }
    args
}

/// The secrets, for the pipe: the root key and, if held, the phrase.
fn handoff_of(app: &App) -> crate::update::Handoff {
    crate::update::Handoff {
        root_seed: app.authority.as_ref().map(|a| a.to_seed()),
        phrase_entropy: app
            .held_phrase
            .as_ref()
            .and_then(|p| stillpost_client::protocol::phrase::phrase_entropy(p).ok()),
    }
}
