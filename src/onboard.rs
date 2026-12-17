//! Onboarding: what the TUI shows when its store holds no account.
//!
//! Three ways in, on one screen:
//!
//! - **Create an account.** A device name, then the recovery phrase,
//!   shown once with what it means (architecture draft: the phrase is a
//!   single point of failure and the only way back from a lost device,
//!   and clients MUST explain this). The user confirms two of its words
//!   so that "write it down" is not skipped. The phrase is never
//!   stored, copied or sent, and it is zeroed when the screen closes.
//! - **Recover from the phrase.** The phrase is typed masked, then the
//!   address of one of the account's homes, where its record is logged:
//!   recovery revokes the lost device there (architecture draft,
//!   "Backup and migration": a restored device MUST also revoke the
//!   device that was lost).
//! - **Add this device to an account.** The pairing code the existing
//!   device shows (`:pair` there) is pasted here, and the screen waits
//!   for `:pair accept` on that device.
//!
//! No home is assumed anywhere: a new account starts with none, and
//! the first one is added inside the client (`:home add`).

use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use stillpost_client::pairing::PendingJoin;
use stillpost_client::{Client, Config, HttpTransport, RootAuthority};
use zeroize::Zeroize;

type Term = Terminal<CrosstermBackend<std::io::Stdout>>;

/// What onboarding hands back: the client, the root authority when this
/// session created or recovered the account, and a line for the status
/// bar.
pub struct Onboarded {
    pub client: Client,
    pub authority: Option<RootAuthority>,
    pub status: String,
}

enum Path {
    Create,
    Recover,
    Pair,
}

enum Step {
    Welcome,
    Name(Path),
    /// The new phrase, and the two word positions (0-based) to confirm.
    Phrase {
        client: Box<Client>,
        authority: RootAuthority,
        phrase: String,
        ask: [usize; 2],
        error: Option<String>,
    },
    RecoverPhrase,
    RecoverHome {
        client: Box<Client>,
        authority: RootAuthority,
    },
    PairCode,
    PairWait {
        pending: Box<PendingJoin>,
        since: Instant,
    },
}

/// A phrase as it is shown while it is typed: a finished word is
/// `***`, the word in progress one `*` per letter, so the word count
/// and position are visible without any word.
pub fn mask_phrase(phrase: &str) -> String {
    let mut parts: Vec<&str> = phrase.split(' ').collect();
    let last = parts.pop().unwrap_or("");
    let mut out: Vec<String> = parts
        .iter()
        .map(|w| {
            if w.is_empty() {
                String::new()
            } else {
                "***".to_string()
            }
        })
        .collect();
    out.push("*".repeat(last.chars().count()));
    out.join(" ")
}

/// Runs onboarding on `terminal`. `None` when the user quits.
pub fn run(terminal: &mut Term, mut config: Config) -> Option<Onboarded> {
    let mut step = Step::Welcome;
    let mut input = String::new();
    let mut error: Option<String> = None;
    loop {
        let _ = terminal.draw(|f| draw(f, &step, &input, error.as_deref()));
        // Pairing waits on the other device: poll while no key comes.
        if let Step::PairWait { .. } = &step {
            if !event::poll(Duration::from_secs(2)).unwrap_or(false) {
                let Step::PairWait { pending, since } = std::mem::replace(&mut step, Step::Welcome)
                else {
                    unreachable!()
                };
                match pending.try_finish() {
                    Ok(Ok(client)) => {
                        return Some(Onboarded {
                            client,
                            authority: None,
                            status: "this device joined the account".into(),
                        });
                    }
                    Ok(Err(p)) => {
                        step = Step::PairWait {
                            pending: Box::new(p),
                            since,
                        };
                    }
                    Err(e) => {
                        error = Some(format!("pairing failed: {e}"));
                        step = Step::Welcome;
                    }
                }
                continue;
            }
        }
        let Ok(Event::Key(k)) = event::read() else {
            continue;
        };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            wipe(&mut step, &mut input);
            return None;
        }
        // Line editing for the steps that take text.
        let editing = !matches!(step, Step::Welcome | Step::PairWait { .. });
        if editing {
            match k.code {
                KeyCode::Char(c) => {
                    input.push(c);
                    continue;
                }
                KeyCode::Backspace => {
                    input.pop();
                    continue;
                }
                KeyCode::Esc => {
                    wipe(&mut step, &mut input);
                    step = Step::Welcome;
                    error = None;
                    continue;
                }
                KeyCode::Enter => {}
                _ => continue,
            }
        }
        error = None;
        step = match std::mem::replace(&mut step, Step::Welcome) {
            Step::Welcome => match k.code {
                KeyCode::Char('n') => Step::Name(Path::Create),
                KeyCode::Char('r') => Step::Name(Path::Recover),
                KeyCode::Char('p') => Step::Name(Path::Pair),
                KeyCode::Char('q') | KeyCode::Esc => return None,
                _ => Step::Welcome,
            },
            Step::Name(path) => {
                let name = input.trim().to_string();
                input.clear();
                config.device_name = if name.is_empty() {
                    "terminal".into()
                } else {
                    name
                };
                match path {
                    Path::Create => {
                        busy(terminal, "Making your keys (a few seconds)...");
                        match RootAuthority::generate().and_then(|(a, phrase)| {
                            Client::join(config.clone(), &a).map(|c| (c, a, phrase))
                        }) {
                            Ok((client, authority, phrase)) => {
                                let n = phrase.split_whitespace().count().max(2);
                                let a = random_below(n);
                                let mut b = random_below(n - 1);
                                if b >= a {
                                    b += 1;
                                }
                                let mut ask = [a, b];
                                ask.sort();
                                Step::Phrase {
                                    client: Box::new(client),
                                    authority,
                                    phrase,
                                    ask,
                                    error: None,
                                }
                            }
                            Err(e) => {
                                error = Some(format!("setup failed: {e}"));
                                Step::Welcome
                            }
                        }
                    }
                    Path::Recover => Step::RecoverPhrase,
                    Path::Pair => Step::PairCode,
                }
            }
            Step::Phrase {
                client,
                authority,
                mut phrase,
                ask,
                ..
            } => {
                let words: Vec<&str> = phrase.split_whitespace().collect();
                let typed: Vec<String> =
                    input.split_whitespace().map(|w| w.to_lowercase()).collect();
                let ok = typed.len() == 2
                    && typed[0] == words[ask[0]].to_lowercase()
                    && typed[1] == words[ask[1]].to_lowercase();
                input.zeroize();
                if ok {
                    phrase.zeroize();
                    return Some(Onboarded {
                        client: *client,
                        authority: Some(authority),
                        status: "account made. No homes yet: :home add ADDRESS".into(),
                    });
                }
                Step::Phrase {
                    client,
                    authority,
                    phrase,
                    ask,
                    error: Some(format!(
                        "those are not words {} and {}: check what you wrote down",
                        ask[0] + 1,
                        ask[1] + 1
                    )),
                }
            }
            Step::RecoverPhrase => {
                busy(
                    terminal,
                    "Deriving your keys from the phrase (a few seconds)...",
                );
                let result = Client::recover(config.clone(), input.trim());
                input.zeroize();
                match result {
                    Ok((client, authority)) => Step::RecoverHome {
                        client: Box::new(client),
                        authority,
                    },
                    Err(e) => {
                        error = Some(format!("that phrase does not recover an account: {e}"));
                        Step::RecoverPhrase
                    }
                }
            }
            Step::RecoverHome {
                mut client,
                authority,
            } => {
                let address = input.trim().trim_end_matches('/').to_string();
                input.clear();
                if address.is_empty() {
                    return Some(Onboarded {
                        client: *client,
                        authority: Some(authority),
                        status: "recovered without a home: earlier devices are NOT revoked \
                                 yet; add a home, then :revoke lost"
                            .into(),
                    });
                }
                busy(
                    terminal,
                    "Finding your account and revoking the lost device...",
                );
                let outcome = client.add_home(&address).and_then(|()| {
                    client.recover_account(&authority, &HttpTransport::new(&address))
                });
                match outcome {
                    Ok(n) => {
                        return Some(Onboarded {
                            client: *client,
                            authority: Some(authority),
                            status: format!(
                                "recovered: {n} earlier device(s) revoked; your contact code is new"
                            ),
                        });
                    }
                    Err(e) => {
                        let _ = client.remove_home(&address);
                        error = Some(format!("{address}: {e}"));
                        Step::RecoverHome { client, authority }
                    }
                }
            }
            Step::PairCode => {
                let code = input.trim().to_string();
                input.clear();
                let bytes: Option<Vec<u8>> = (0..code.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(code.get(i..i + 2)?, 16).ok())
                    .collect();
                match bytes.map(|b| Client::pair_join(config.clone(), &b)) {
                    Some(Ok(pending)) => Step::PairWait {
                        pending: Box::new(pending),
                        since: Instant::now(),
                    },
                    Some(Err(e)) => {
                        error = Some(format!("pairing failed: {e}"));
                        Step::PairCode
                    }
                    None => {
                        error = Some(
                            "a pairing code is hex: paste it as the other device shows it".into(),
                        );
                        Step::PairCode
                    }
                }
            }
            Step::PairWait { pending, since } => {
                if k.code == KeyCode::Esc {
                    Step::Welcome
                } else {
                    Step::PairWait { pending, since }
                }
            }
        };
    }
}

fn wipe(step: &mut Step, input: &mut String) {
    input.zeroize();
    if let Step::Phrase { phrase, .. } = step {
        phrase.zeroize();
    }
}

fn random_below(n: usize) -> usize {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    (u64::from_le_bytes(b) % n as u64) as usize
}

fn busy(terminal: &mut Term, what: &str) {
    let what = what.to_string();
    let _ = terminal.draw(|f| {
        let p = Paragraph::new(what)
            .alignment(Alignment::Center)
            .block(Block::default().borders(Borders::ALL).title(" stillpost "));
        f.render_widget(p, f.area());
    });
}

fn draw(f: &mut ratatui::Frame, step: &Step, input: &str, error: Option<&str>) {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines: Vec<Line> = Vec::new();
    let mut prompt: Option<(String, String)> = None;
    match step {
        Step::Welcome => {
            lines.push(Line::from(Span::styled("Welcome to Stillpost.", bold)));
            lines.push(Line::from(""));
            lines.push(Line::from("There is no account on this device yet."));
            lines.push(Line::from(""));
            lines.push(Line::from("  n   Create a new account"));
            lines.push(Line::from(
                "  r   Recover an account from its recovery phrase",
            ));
            lines.push(Line::from(
                "  p   Add this device to an account you already have",
            ));
            lines.push(Line::from(""));
            lines.push(Line::from("  q   Quit"));
        }
        Step::Name(path) => {
            lines.push(Line::from(Span::styled(
                match path {
                    Path::Create => "Create an account",
                    Path::Recover => "Recover an account",
                    Path::Pair => "Add this device",
                },
                bold,
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(
                "Name this device, so you can tell your devices apart (for example \"laptop\").",
            ));
            prompt = Some(("Device name".into(), input.to_string()));
        }
        Step::Phrase {
            phrase, ask, error, ..
        } => {
            lines.push(Line::from(Span::styled("Your recovery phrase", bold)));
            lines.push(Line::from(""));
            for (row, chunk) in phrase
                .split_whitespace()
                .collect::<Vec<_>>()
                .chunks(4)
                .enumerate()
            {
                let cells: Vec<String> = chunk
                    .iter()
                    .enumerate()
                    .map(|(i, w)| format!("{:>2}. {:<12}", row * 4 + i + 1, w))
                    .collect();
                lines.push(Line::from(format!("  {}", cells.join(" "))));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(
                "This phrase is your account. It is the only way back if you lose every device, \
                 and anyone who has it can take the account over.",
            ));
            lines.push(Line::from(
                "Write it on paper and keep it somewhere safe. This client does not store it, \
                 copy it or send it anywhere, and will not show it again.",
            ));
            if let Some(e) = error {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(e.clone(), bold)));
            }
            prompt = Some((
                format!(
                    "To confirm, type words {} and {}, separated by a space",
                    ask[0] + 1,
                    ask[1] + 1
                ),
                input.to_string(),
            ));
        }
        Step::RecoverPhrase => {
            lines.push(Line::from(Span::styled("Recover an account", bold)));
            lines.push(Line::from(""));
            lines.push(Line::from(
                "Type your recovery phrase, words separated by spaces. It is not shown as you type.",
            ));
            prompt = Some(("Phrase".into(), mask_phrase(input)));
        }
        Step::RecoverHome { .. } => {
            lines.push(Line::from(Span::styled("Recovered", bold)));
            lines.push(Line::from(""));
            lines.push(Line::from(
                "Your keys are back. Give the address of one of your homes: the client finds your \
                 account there and revokes the device you lost, so it can no longer read new \
                 messages.",
            ));
            lines.push(Line::from(
                "Enter with no address skips this; the lost device then stays on your account \
                 until you do it (:revoke lost).",
            ));
            prompt = Some(("Home address".into(), input.to_string()));
        }
        Step::PairCode => {
            lines.push(Line::from(Span::styled("Add this device", bold)));
            lines.push(Line::from(""));
            lines.push(Line::from(
                "On a device that already has your account, type :pair. Paste the code it shows \
                 here. The code is secret: show it to this device only.",
            ));
            prompt = Some(("Pairing code".into(), input.to_string()));
        }
        Step::PairWait { since, .. } => {
            lines.push(Line::from(Span::styled(
                "Waiting for your other device",
                bold,
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(
                "On the device that showed the code, type :pair accept (add 30 or all to bring \
                 over message history).",
            ));
            lines.push(Line::from(""));
            lines.push(Line::from(format!(
                "Waiting {}s. Esc cancels.",
                since.elapsed().as_secs()
            )));
        }
    }
    if let Some(e) = error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(e.to_string(), bold)));
    }
    let area = f.area();
    let [body, foot] = Layout::vertical([Constraint::Min(5), Constraint::Length(3)]).areas(area);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(" stillpost ")),
        body,
    );
    let foot_text = match &prompt {
        Some((label, value)) => format!("{label}: {value}█   (Enter continues, Esc goes back)"),
        None => "Ctrl-C quits".into(),
    };
    f.render_widget(
        Paragraph::new(foot_text).block(Block::default().borders(Borders::ALL)),
        foot,
    );
}
