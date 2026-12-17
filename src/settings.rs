//! TUI settings: the few choices the interface remembers between runs,
//! kept in a small text file beside the client store (`tui-settings`,
//! one `key value` per line).
//!
//! They are changed with `:settings` (an overlay: `j`/`k` select,
//! Enter cycles a value, Esc closes), and some also directly:
//! `:canary on|off`, and the argument of `:pair accept`.
//!
//! - **canary**: whether the poller checks each home's signed canary.
//!   The canary is the operator's statement that nothing has been
//!   compelled, and its freshness is the only signal a client gets
//!   when a home is seized or coerced; with the check off, a late or
//!   missing canary goes unreported, so turning it off is a deliberate
//!   choice. A home that disclosed a seizure is still shown.
//! - **pair_history**: what `:pair accept` sends to a new device when
//!   no argument is given: `none` (the draft's default), the last 30
//!   days, or all of it.

use std::path::{Path, PathBuf};

/// What `:pair accept` brings over by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairHistory {
    None,
    Days30,
    All,
}

impl PairHistory {
    pub fn label(&self) -> &'static str {
        match self {
            PairHistory::None => "none",
            PairHistory::Days30 => "30 days",
            PairHistory::All => "all",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "0" => Some(PairHistory::None),
            "30" | "30d" | "30 days" => Some(PairHistory::Days30),
            "all" | "on" => Some(PairHistory::All),
            _ => None,
        }
    }

    fn cycle(&self) -> Self {
        match self {
            PairHistory::None => PairHistory::Days30,
            PairHistory::Days30 => PairHistory::All,
            PairHistory::All => PairHistory::None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub canary_checks: bool,
    pub pair_history: PairHistory,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            canary_checks: true,
            pair_history: PairHistory::None,
        }
    }
}

impl Settings {
    /// Where the settings live for a client store.
    pub fn path(store: &Path) -> PathBuf {
        store.join("tui-settings")
    }

    /// Reads the settings, or the defaults when the file is absent or a
    /// line is not understood.
    pub fn load(path: &Path) -> Self {
        let mut out = Settings::default();
        let Ok(raw) = std::fs::read_to_string(path) else {
            return out;
        };
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = match line.split_once(char::is_whitespace) {
                Some((k, v)) => (k, v.trim()),
                None => (line, ""),
            };
            let _ = out.set(key, value);
        }
        out
    }

    /// Writes the settings; the directory must exist (it is the store).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = format!(
            "# stillpost-tui settings (see :settings)\ncanary {}\npair_history {}\n",
            if self.canary_checks { "on" } else { "off" },
            self.pair_history
                .label()
                .split_whitespace()
                .next()
                .unwrap_or("none"),
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, text)
    }

    /// The rows of the settings overlay: key, value shown, one line each.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        vec![
            (
                "canary",
                if self.canary_checks {
                    "check homes' canaries (on)".into()
                } else {
                    "ignored (off): a coerced home will not be flagged".into()
                },
            ),
            (
                "pair_history",
                format!(":pair accept sends {}", self.pair_history.label()),
            ),
        ]
    }

    /// Sets one key from a command line: `canary on|off`,
    /// `pair_history none|30|all`.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "canary" => {
                self.canary_checks = match value.to_ascii_lowercase().as_str() {
                    "on" | "true" | "1" | "check" => true,
                    "off" | "false" | "0" | "ignore" => false,
                    _ => return Err("canary takes on or off".into()),
                };
                Ok(())
            }
            "pair_history" | "pair" => match PairHistory::parse(value) {
                Some(h) => {
                    self.pair_history = h;
                    Ok(())
                }
                None => Err("pair_history takes none, 30 or all".into()),
            },
            other => Err(format!("no setting {other}")),
        }
    }

    /// Cycles the value of row `index` (the overlay's Enter).
    pub fn cycle(&mut self, index: usize) {
        match index {
            0 => self.canary_checks = !self.canary_checks,
            1 => self.pair_history = self.pair_history.cycle(),
            _ => {}
        }
    }
}

/// Settings of the whole store rather than one account: which account a
/// launch opens when `--account` is not given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalSettings {
    pub default_account: String,
}

impl GlobalSettings {
    /// One small file at the accounts root.
    pub fn path(accounts_root: &Path) -> PathBuf {
        accounts_root.join("tui-default-account")
    }

    pub fn load(path: &Path) -> Self {
        let default_account = std::fs::read_to_string(path)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        GlobalSettings { default_account }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if self.default_account.is_empty() {
            let _ = std::fs::remove_file(path);
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, format!("{}\n", self.default_account))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("stillpost-tui-settings-{}", std::process::id()));
        let path = Settings::path(&dir);
        let mut s = Settings::default();
        assert!(s.canary_checks);
        s.cycle(0);
        assert!(!s.canary_checks);
        s.cycle(1);
        assert_eq!(s.pair_history, PairHistory::Days30);
        s.save(&path).unwrap();
        let read = Settings::load(&path);
        assert_eq!(read, s);
        assert!(read.rows()[0].1.contains("coerced"));
        let mut s = Settings::default();
        assert!(s.set("canary", "off").is_ok());
        assert!(!s.canary_checks);
        assert!(s.set("canary", "maybe").is_err());
        assert!(s.set("pair", "all").is_ok());
        assert_eq!(s.pair_history, PairHistory::All);
        assert!(s.set("nope", "1").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
