//! The TUI's state, apart from the terminal: modes, panes, the message
//! log, the compose and command buffers, and the actions a key can
//! ask for. The view ([`crate::ui`]) renders this and nothing else;
//! the keymap ([`crate::keys`]) translates events into calls here.

use std::collections::BTreeMap;

use stillpost_client::{Client, Config, RootAuthority};

/// A message in the log, one direction of one conversation.
#[derive(Clone, Debug)]
pub struct LogEntry {
    pub from_peer: bool,
    pub text: String,
}

/// What the terminal is doing right now. The layers, innermost wins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Browsing the contact list (the start mode).
    List,
    /// A conversation is open.
    Conversation,
    /// Typing a message to the selected peer.
    Compose,
    /// Typing a `:` command.
    Command,
    /// Pasting a contact code (128 hex characters).
    Paste,
    /// The profile overlay: this account's code as Stillcode art.
    Profile,
    /// A one-line notice is showing (dismissed by any key).
    Notice,
    /// A looked-up home waits for the user: register, trust only, or
    /// cancel (`app.pending_home`).
    ConfirmHome,
    /// The settings overlay (`:settings`): j/k select, Enter cycles.
    Settings,
    /// The account menu (`:accounts`): Enter switches, `d` sets the
    /// launch default, `n` starts a new one.
    Accounts,
    /// The recovery phrase this session holds, shown with its actions
    /// (`c` copy, `s` save as text, Esc close).
    Phrase,
    /// The pairing code, shown with `c` to copy it.
    Pair,
    /// A passphrase for an encrypted phrase file (`:recovery save` or
    /// `open`): masked, Enter confirms, Esc cancels.
    Passphrase,
    /// Typing the recovery phrase (`:recovery` with none held): the
    /// masked input, Enter recovers, Esc cancels.
    Recover,
    /// A file opened with `:view`, drawn over the screen.
    Preview,
}

impl Mode {
    /// Modes that take line input share one editing behaviour.
    fn takes_input(&self) -> bool {
        matches!(self, Mode::Compose | Mode::Command | Mode::Paste)
    }
}

/// The pane the list keys move within.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Contacts,
    Log,
}

pub struct App {
    /// The account, shared with the poller thread.
    pub client: std::sync::Arc<std::sync::Mutex<Client>>,
    /// Kept for the session: locator publishing and roster actions need
    /// the root key, which exists only while it is held.
    pub authority: Option<RootAuthority>,
    /// Root keys this session took, per account, so switching back within
    /// one process does not ask for the phrase again. Never written.
    pub authorities: std::collections::BTreeMap<String, RootAuthority>,
    pub config: Config,

    pub mode: Mode,
    pub pane: Pane,
    /// Selected contact (account id hex) in the list.
    pub selected: usize,
    /// The conversation open in the right pane, if any: peer hex.
    pub open: Option<String>,
    /// Every conversation's log, keyed by peer hex.
    pub logs: BTreeMap<String, Vec<LogEntry>>,
    /// The rolling status line: the last thing worth telling the user.
    pub status: String,
    /// The single-line notice, shown until a key is pressed.
    pub notice: Option<String>,
    /// A home looked up by `:home add`, and whether this account is
    /// already registered there.
    pub pending_home: Option<(crate::homes::Found, bool)>,
    /// Onion hops every message goes through, when set (`--hops`).
    pub hops: Vec<stillpost_client::OnionHop>,
    /// The BLE radio, when one was opened with :ble on.
    pub ble:
        Option<std::sync::Arc<std::sync::Mutex<Option<stillpost_client::ble_os::BtleplugRadio>>>>,
    /// The LoRa link, when one was opened with --lora.
    pub lora: Option<std::sync::Arc<std::sync::Mutex<crate::poll::LoraState>>>,
    /// The last home refusal shown, so a repeating one is not re-shown.
    pub home_alert: Option<String>,
    /// Client notices already shown.
    pub seen_notices: Vec<String>,
    /// The settings, shared with the poller (the canary check reads
    /// one of them every tick).
    pub settings: std::sync::Arc<std::sync::Mutex<crate::settings::Settings>>,
    /// Where the settings are written back.
    pub settings_path: std::path::PathBuf,
    /// The selected row of the settings overlay.
    pub settings_selected: usize,
    /// The last peer list read, shown while the poller holds the client.
    pub peers_cache: Vec<(String, String)>,
    /// A newer release the check found (`:update` applies it).
    pub update_available: Option<String>,
    /// The directory holding every account: `main` is the store itself,
    /// and each other account is `accounts/<name>` under it.
    pub accounts_root: std::path::PathBuf,
    /// The account this session is on (nothing is written back: another
    /// terminal keeps its own).
    pub active_account: String,
    /// The store-wide settings (the default account at launch).
    pub global_settings: crate::settings::GlobalSettings,
    pub global_path: std::path::PathBuf,
    /// The file preview opened with `:view`, and what to call it.
    pub preview: Option<crate::preview::Preview>,
    pub preview_title: String,
    /// How many lines the preview is scrolled down.
    pub preview_scroll: usize,
    /// The terminal's graphics protocol and font size, queried once.
    pub picker: Option<ratatui_image::picker::Picker>,
    /// Line input for Compose / Command / Paste.
    pub input: String,
    /// Set when a redraw is needed (every key sets it; the poller sets
    /// it when mail arrives).
    pub dirty: bool,
    /// The command names (or subcommands) the current `:` word may
    /// become, and the one selected with the arrow keys.
    pub suggestions: Vec<String>,
    pub suggestion_sel: usize,
    /// The recovery phrase of an account made in this session, kept in
    /// memory only so the user can ask to see it again (never written,
    /// and cleared when the account changes). An explicit request is the
    /// only thing that shows it, as the devices draft allows.
    pub held_phrase: Option<String>,
    /// The 24 boxes of the recovery entry, and the active one.
    pub recover_words: Vec<String>,
    pub recover_box: usize,
    /// The pairing code, while it is shown (`:pair`).
    pub pair_code: Option<String>,
    /// Clients of accounts left this session, kept so a switch back is
    /// instant (the same process, nothing written).
    pub account_clients: std::collections::BTreeMap<String, stillpost_client::Client>,
    /// A switch the poller's lock held off; retried each tick.
    pub pending_switch: Option<String>,
    /// The file a passphrase is being asked for, and whether it is being
    /// opened (rather than written).
    pub pending_path: Option<String>,
    pub pending_open: bool,
    /// The local profile: a display name and a line about you. Published
    /// nowhere yet (-00 has no profile content type; pinned for -01).
    pub profile_name: String,
    pub profile_about: String,
    /// Bumped when the account changes: poll results from before it are
    /// dropped, so an old account's failure never shows against the new one.
    pub generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Set when the terminal title must be rewritten.
    pub title_dirty: bool,
    /// The selected row of the account menu.
    pub accounts_sel: usize,
    /// Frames left of the activity spinner: set when a poll is asked for,
    /// cleared by the poller's quiet answer.
    pub busy_frames: u8,
}

impl App {
    pub fn new(
        client: std::sync::Arc<std::sync::Mutex<Client>>,
        authority: Option<RootAuthority>,
        config: Config,
    ) -> Self {
        let settings_path = crate::settings::Settings::path(&config.storage);
        let (profile_name, profile_about) = load_profile(&config.storage);
        App {
            client,
            authority,
            authorities: std::collections::BTreeMap::new(),
            config,
            mode: Mode::List,
            pane: Pane::Contacts,
            selected: 0,
            open: None,
            logs: BTreeMap::new(),
            status: String::new(),
            notice: None,
            pending_home: None,
            home_alert: None,
            seen_notices: Vec::new(),
            settings: std::sync::Arc::new(std::sync::Mutex::new(crate::settings::Settings::load(
                &settings_path,
            ))),
            settings_path,
            settings_selected: 0,
            peers_cache: Vec::new(),
            update_available: None,
            accounts_root: std::path::PathBuf::new(),
            active_account: "main".into(),
            global_settings: Default::default(),
            global_path: std::path::PathBuf::new(),
            preview: None,
            preview_title: String::new(),
            preview_scroll: 0,
            picker: None,
            hops: Vec::new(),
            ble: None,
            lora: None,
            input: String::new(),
            dirty: true,
            busy_frames: 0,
            suggestions: Vec::new(),
            suggestion_sel: 0,
            accounts_sel: 0,
            held_phrase: None,
            recover_words: vec![String::new(); 24],
            recover_box: 0,
            pair_code: None,
            account_clients: std::collections::BTreeMap::new(),
            pending_switch: None,
            pending_path: None,
            pending_open: false,
            profile_name,
            profile_about,
            generation: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            title_dirty: true,
        }
    }

    /// The contacts of the store, ordered as stored: (id hex, name).
    pub fn contacts(&self) -> Vec<(String, String)> {
        let c = self.client.lock().expect("client lock");
        c.contacts
            .values()
            .map(|ct| (ct.account_id.clone(), ct.name.clone()))
            .collect()
    }

    /// Sessions the poller accepted a first message from but that are
    /// not yet in the contact list: shown as unnamed peers.
    pub fn sessions_without_contact(&self) -> Vec<String> {
        let c = self.client.lock().expect("client lock");
        let me = c.account_id().ok();
        c.peer_accounts()
            .iter()
            .filter(|a| Some(**a) != me)
            .map(|a| a.iter().map(|b| format!("{b:02x}")).collect::<String>())
            .filter(|p| !c.contacts.contains_key(p))
            .collect()
    }

    /// The whole peer list for the left pane: contacts first, then
    /// unnamed sessions.
    ///
    /// The poller holds the client for as long as a poll takes (network
    /// and all), so the UI never waits for it: it takes the list when
    /// the lock is free and shows the last one otherwise. That is what
    /// keeps keys responsive while mail is being fetched.
    pub fn peers(&mut self) -> Vec<(String, String)> {
        let Ok(c) = self.client.try_lock() else {
            return self.peers_cache.clone();
        };
        let mut out: Vec<(String, String)> = c
            .contacts
            .values()
            .map(|ct| (ct.account_id.clone(), ct.name.clone()))
            .collect();
        let me = c.account_id().ok();
        for a in c.peer_accounts() {
            if Some(a) == me {
                continue;
            }
            let p: String = a.iter().map(|b| format!("{b:02x}")).collect();
            if !c.contacts.contains_key(&p) {
                out.push((p, "(new)".into()));
            }
        }
        drop(c);
        self.peers_cache = out.clone();
        out
    }

    pub fn set_status(&mut self, status: impl Into<String>) {
        self.status = status.into();
    }

    pub fn show_notice(&mut self, notice: impl Into<String>) {
        self.notice = Some(notice.into());
        self.mode = Mode::Notice;
    }

    /// Moves within the active pane; returns whether it did anything.
    pub fn move_selection(&mut self, delta: i32) -> bool {
        match self.pane {
            Pane::Contacts => {
                let n = self.peers().len();
                if n == 0 {
                    return false;
                }
                let next = (self.selected as i64 + delta as i64).rem_euclid(n as i64) as usize;
                if next != self.selected {
                    self.selected = next;
                    true
                } else {
                    false
                }
            }
            Pane::Log => false,
        }
    }

    /// Opens the conversation of the selected peer.
    pub fn open_selected(&mut self) {
        let peers = self.peers();
        if let Some((id, _)) = peers.get(self.selected) {
            self.open = Some(id.clone());
            self.mode = Mode::Conversation;
            self.pane = Pane::Log;
            self.set_status(format!("conversation with {id}"));
        }
    }

    /// Backs out one layer.
    pub fn back(&mut self) {
        self.mode = match self.mode {
            Mode::Conversation => {
                self.pane = Pane::Contacts;
                Mode::List
            }
            Mode::Compose => Mode::Conversation,
            _ => Mode::List,
        };
        if self.mode == Mode::List {
            self.open = None;
        }
    }

    /// Starts composing to the open peer (or the selected one).
    pub fn start_compose(&mut self) {
        if self.open.is_none() {
            self.open_selected();
        }
        if self.open.is_some() {
            self.input.clear();
            self.mode = Mode::Compose;
        } else {
            self.show_notice("no peer to write to");
        }
    }

    /// Line input: a character, backspace, or submit.
    pub fn input_char(&mut self, c: char) {
        if self.mode.takes_input() {
            self.input.push(c);
        }
    }

    pub fn input_backspace(&mut self) {
        if self.mode.takes_input() {
            self.input.pop();
        }
    }

    /// Appends to a conversation's log.
    pub fn log(&mut self, peer: &str, from_peer: bool, text: &str) {
        self.logs
            .entry(peer.to_string())
            .or_default()
            .push(LogEntry {
                from_peer,
                text: text.to_string(),
            });
        if self.mode == Mode::Notice {
            self.mode = if self.open.is_some() {
                Mode::Conversation
            } else {
                Mode::List
            };
        }
    }
}

/// The local profile (name and about line) from the account's store.
fn load_profile(storage: &std::path::Path) -> (String, String) {
    let raw = std::fs::read_to_string(storage.join("tui-profile")).unwrap_or_default();
    let field = |k: &str| {
        raw.lines()
            .find_map(|l| l.strip_prefix(&format!("{k} ")).map(str::to_string))
            .unwrap_or_default()
    };
    (field("name"), field("about"))
}
