//! The thin view: it renders [`App`] and touches nothing else. Every
//! draw is a pure function of the app state, which is what makes the
//! TestBackend tests possible: the same code that paints a terminal
//! paints a test buffer.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{App, LogEntry, Mode, Pane};

/// One full draw. Called whenever the app is dirty.
pub fn draw(f: &mut Frame, app: &mut App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(8),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .split(f.area());

    draw_main(f, app, chunks[0]);
    draw_status(f, app, chunks[1]);
    if app.mode == Mode::Passphrase {
        // Masked: a passphrase is never shown.
        let box_area = centered(f.area(), 60, 20);
        f.render_widget(Clear, box_area);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("passphrase: ", Style::default().fg(Color::LightMagenta)),
                Span::styled(
                    "*".repeat(app.input.chars().count()),
                    Style::default().fg(Color::White),
                ),
                Span::styled("█", Style::default().fg(Color::LightMagenta)),
            ]))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Magenta))
                    .title(format!(
                        " {} {} ",
                        if app.pending_open { "open" } else { "save" },
                        app.pending_path.clone().unwrap_or_default()
                    )),
            ),
            box_area,
        );
    } else if app.mode == Mode::Pair {
        draw_pair(f, app, f.area());
    } else if app.mode == Mode::Phrase {
        draw_phrase(f, app, f.area());
    } else if app.mode == Mode::Recover {
        draw_recover(f, app, f.area());
    } else if app.mode == Mode::Command {
        // Spotlight-style: the menu is an overlay in the middle, not a
        // line at the bottom, and the input area stays empty.
        draw_command_palette(f, app, f.area());
    } else {
        draw_input(f, app, chunks[2]);
    }

    if app.mode == Mode::Profile {
        draw_profile(f, app, f.area());
    }
    if app.mode == Mode::Settings {
        draw_settings(f, app, f.area());
    }
    if app.mode == Mode::Accounts {
        draw_accounts(f, app, f.area());
    }
    if app.mode == Mode::Preview {
        draw_preview(f, app, f.area());
    }
    if let Some(notice) = app.notice.clone() {
        draw_notice(f, &notice, f.area());
    }
}

fn draw_main(f: &mut Frame, app: &mut App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(34), Constraint::Percentage(66)])
        .split(area);

    // The contact list, with the selection kept in the widget state so
    // scrolling follows it.
    let peers = app.peers();
    let items: Vec<ListItem> = peers
        .iter()
        .map(|(id, name)| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("{name} "), Style::default().fg(peer_color(id))),
                Span::raw(id.get(..12).unwrap_or(id)),
            ]))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(app.selected));
    let list_border = match (app.pane, &app.mode) {
        (Pane::Contacts, _) => Style::default().fg(Color::Cyan),
        _ => Style::default(),
    };
    let title = if app.mode == Mode::List {
        "contacts (j/k, Enter)"
    } else {
        "contacts"
    };
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(list_border),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, cols[0], &mut state);

    // The conversation.
    let (peer, log) = match &app.open {
        Some(peer) => (
            peer.clone(),
            app.logs.get(peer).cloned().unwrap_or_default(),
        ),
        None => (
            String::new(),
            app.peers()
                .first()
                .map(|(id, _)| app.logs.get(id).cloned().unwrap_or_default())
                .unwrap_or_default(),
        ),
    };
    let name = peers
        .iter()
        .find(|(id, _)| *id == peer)
        .map(|(_, n)| n.clone())
        .unwrap_or_default();
    let title = if peer.is_empty() {
        "conversation".to_string()
    } else {
        format!("conversation: {name} {peer}")
    };
    let border = match app.pane {
        Pane::Log => Style::default().fg(Color::Cyan),
        Pane::Contacts => Style::default(),
    };
    let lines: Vec<Line> = log
        .iter()
        .map(entry_line)
        .chain(std::iter::once(if log.is_empty() {
            Line::from(Span::styled(
                "(nothing yet: r refreshes, i writes)",
                Style::default().fg(Color::DarkGray),
            ))
        } else {
            Line::from("")
        }))
        .collect();
    let para = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(border),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(para, cols[1]);
}

fn entry_line(e: &LogEntry) -> Line<'_> {
    let (who, color) = if e.from_peer {
        ("<", Color::Green)
    } else {
        (">", Color::Yellow)
    };
    Line::from(vec![
        Span::styled(format!("{who} "), Style::default().fg(color)),
        Span::raw(e.text.clone()),
    ])
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    let mode: &str = match app.mode {
        Mode::List => "list".into(),
        Mode::Conversation => "conversation".into(),
        Mode::Compose => "compose".into(),
        Mode::Command => "command".into(),
        Mode::Paste => "paste".into(),
        Mode::Profile => "profile".into(),
        Mode::Notice => "notice".into(),
        Mode::ConfirmHome => "home".into(),
        Mode::Settings => "settings".into(),
        Mode::Accounts => "accounts".into(),
        Mode::Recover => "recover".into(),
        Mode::Phrase => "phrase".into(),
        Mode::Passphrase => "passphrase".into(),
        Mode::Pair => "pair".into(),
        Mode::Preview => "preview".into(),
    };
    let status = if app.status.is_empty() {
        Span::raw("")
    } else {
        Span::styled(
            format!(" | {}", app.status),
            Style::default().fg(Color::Gray),
        )
    };
    let line = Line::from(vec![
        Span::styled(
            "stillpost",
            Style::default()
                .fg(Color::Blue)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        // A spinner while a poll is out (busy_frames counts down).
        Span::styled(
            if app.busy_frames > 0 {
                format!(
                    "{} ",
                    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"][app.busy_frames as usize % 8]
                )
            } else {
                String::new()
            },
            Style::default().fg(Color::LightMagenta),
        ),
        Span::styled(mode, Style::default().fg(Color::Cyan)),
        Span::raw(" | j/k move - Enter open - i write - r refresh - : help"),
        status,
    ]);
    f.render_widget(Paragraph::new(line), area);
}

/// The `:` palette: a centered box with the line being typed and the
/// matching commands under it, the matched prefix colored and the
/// selected entry marked (Up/Down move the selection).
fn draw_command_palette(f: &mut Frame, app: &App, area: Rect) {
    let shown = app.suggestions.len().min(8) as u16;
    let height = 3 + if shown > 0 { shown + 1 } else { 0 };
    let width = area.width.saturating_sub(4).min(72);
    let box_area = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + area.height.saturating_sub(height) / 3,
        width,
        height: height.min(area.height),
    };
    f.render_widget(Clear, box_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(Color::Magenta))
        .title(Span::styled(
            " command ",
            Style::default()
                .fg(Color::LightMagenta)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(box_area);
    f.render_widget(block, box_area);
    let mut lines = vec![Line::from(vec![
        Span::styled(
            ": ",
            Style::default()
                .fg(Color::LightMagenta)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(app.input.clone(), Style::default().fg(Color::White)),
        Span::styled("█", Style::default().fg(Color::LightMagenta)),
    ])];
    if !app.suggestions.is_empty() {
        lines.push(Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(Color::DarkGray),
        )));
        let word_len = app
            .input
            .split_whitespace()
            .last()
            .map(|w| w.len())
            .unwrap_or(0);
        for (i, cmd) in app.suggestions.iter().enumerate().take(8) {
            let selected = i == app.suggestion_sel;
            let matched = cmd.len().min(word_len);
            let mut spans = vec![Span::styled(
                if selected { "▸ " } else { "  " },
                Style::default().fg(Color::LightMagenta),
            )];
            // The part the typed word matches, then the rest: colored
            // differently, so the completion is readable at a glance.
            spans.push(Span::styled(
                cmd[..matched].to_string(),
                Style::default()
                    .fg(if selected {
                        Color::LightGreen
                    } else {
                        Color::LightCyan
                    })
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                cmd[matched..].to_string(),
                Style::default().fg(Color::Gray),
            ));
            let mut line = Line::from(spans);
            if selected {
                line = line.style(Style::default().bg(Color::Rgb(40, 40, 60)));
            }
            lines.push(line);
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_input(f: &mut Frame, app: &App, area: Rect) {
    let (label, body) = match app.mode {
        Mode::Compose => ("write", app.input.clone()),
        Mode::Paste => ("paste code", app.input.clone()),
        // Masked word by word: the word count and position show, the
        // words do not.
        // (Recover is drawn full screen: see draw_recover.)
        Mode::Recover => return,
        _ => return,
    };
    let text = format!("{label} {body}");
    let box_area = centered(area, 80, 100);
    let para = Paragraph::new(text).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Magenta)),
    );
    f.render_widget(Clear, box_area);
    f.render_widget(para, box_area);
}

fn draw_profile(f: &mut Frame, app: &App, area: Rect) {
    let Ok(code) = app.client.lock().expect("client lock").contact_code() else {
        return;
    };
    // 18 pixels per radius: about 24 half-block lines, a size that fits
    // the commonest terminals.
    let art = crate::codes::contact_code_art(&code, 18);
    let hex = crate::codes::contact_code_hex(&code);
    let w = area.width.saturating_sub(10).min(88);
    let inner = w.saturating_sub(2) as usize;
    // The art keeps its columns: every line gets the same left pad, never
    // per-line centering (that would shift the half-blocks apart).
    let art_w = art.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    let pad = " ".repeat(inner.saturating_sub(art_w) / 2);
    let mut lines: Vec<Line> = Vec::new();
    for l in art.lines() {
        lines.push(Line::from(Span::styled(
            format!("{pad}{}", l.trim_end()),
            Style::default().fg(Color::LightBlue),
        )));
    }
    lines.push(Line::from(""));
    // Two 64-character lines, so nothing clips and copying is easy.
    for half in [&hex[..64], &hex[64..]] {
        lines.push(Line::from(Span::styled(
            format!("{pad}{half}"),
            Style::default().fg(Color::Gray),
        )));
    }
    lines.push(Line::from(""));
    // The local profile: kept on this device, published nowhere yet.
    let who = if app.profile_name.is_empty() {
        "(no name yet: :profile name TEXT)"
    } else {
        &app.profile_name
    };
    lines.push(Line::from(Span::styled(
        format!("{pad}name   {who}"),
        Style::default().fg(Color::LightGreen),
    )));
    if !app.profile_about.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("{pad}about  {}", app.profile_about),
            Style::default().fg(Color::Gray),
        )));
    }
    let (devices, homes) = {
        let c = app.client.lock().expect("client lock");
        (
            c.my_locator_record()
                .map(|r| r.roster.devices.len())
                .unwrap_or(0),
            c.homes().len(),
        )
    };
    lines.push(Line::from(Span::styled(
        format!(
            "{pad}device {} · {devices} device(s) · {homes} home(s)",
            app.config.device_name
        ),
        Style::default().fg(Color::DarkGray),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!("{pad}A peer pastes the hex, or photographs the art with the Android client when it lands."),
        Style::default().fg(Color::DarkGray),
    )));
    lines.push(Line::from(Span::styled(
        format!("{pad}c copy  ·  Esc close"),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )));
    let h = (lines.len() as u16 + 2).min(area.height);
    let box_area = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + area.height.saturating_sub(h) / 3,
        width: w,
        height: h,
    };
    f.render_widget(Clear, box_area);
    f.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(Span::styled(
                    " contact code ",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
        ),
        box_area,
    );
}

/// The pairing code, with c to copy it, in 64-character lines.
fn draw_pair(f: &mut Frame, app: &App, area: Rect) {
    let Some(code) = &app.pair_code else {
        return;
    };
    let w = area.width.saturating_sub(10).min(88);
    let inner = w.saturating_sub(2) as usize;
    let mut lines: Vec<Line> = Vec::new();
    for chunk in code.as_bytes().chunks(inner.max(16)) {
        lines.push(Line::from(Span::styled(
            String::from_utf8_lossy(chunk).into_owned(),
            Style::default().fg(Color::LightYellow),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "On the new device, paste this code (stillpost-tui --pair CODE).",
        Style::default().fg(Color::Gray),
    )));
    lines.push(Line::from(Span::styled(
        "It is a secret: show it only to that device.",
        Style::default().fg(Color::Yellow),
    )));
    lines.push(Line::from(Span::styled(
        "Then here: :pair accept [none|30|all]",
        Style::default().fg(Color::Gray),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "c copy  ·  Esc close",
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )));
    let h = (lines.len() as u16 + 2).min(area.height);
    let box_area = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + area.height.saturating_sub(h) / 3,
        width: w,
        height: h,
    };
    f.render_widget(Clear, box_area);
    f.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Magenta))
                    .title(Span::styled(
                        " pairing code ",
                        Style::default()
                            .fg(Color::LightMagenta)
                            .add_modifier(Modifier::BOLD),
                    )),
            )
            .wrap(Wrap { trim: false }),
        box_area,
    );
}

fn draw_notice(f: &mut Frame, notice: &str, area: Rect) {
    let box_area = centered(area, 60, 60);
    let para = Paragraph::new(notice)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("note")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
    f.render_widget(Clear, box_area);
    f.render_widget(para, box_area);
}

/// A popup with a fixed height (for content that must not clip), centred.

fn centered(outer: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let popup = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(outer);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup[1])[1]
}

/// One row of a full-screen menu.
pub struct MenuRow {
    /// A section header when `label` is empty and `value` is set.
    pub label: String,
    pub value: String,
    pub detail: String,
}

/// A full-screen menu, laid out like the home screen: a titled frame,
/// section headers, rows with a value and an explanation, the selected
/// row marked and highlighted, and the keys in the footer.
fn draw_menu(
    f: &mut Frame,
    area: Rect,
    title: &str,
    subtitle: &str,
    rows: &[MenuRow],
    selected: usize,
    footer: &str,
    accent: Color,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(accent))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(
        subtitle.to_string(),
        Style::default().fg(Color::Gray),
    )));
    lines.push(Line::from(""));
    // The row's own index among selects (headers do not count).
    let mut selectable = 0usize;
    for row in rows {
        if row.label.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                row.value.clone(),
                Style::default()
                    .fg(accent)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            )));
            continue;
        }
        let is_sel = selectable == selected;
        selectable += 1;
        let label_style = if is_sel {
            Style::default()
                .fg(Color::Black)
                .bg(accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let value_style = if is_sel {
            Style::default().fg(Color::Black).bg(accent)
        } else {
            Style::default().fg(Color::LightGreen)
        };
        let detail_style = if is_sel {
            Style::default().fg(Color::Rgb(30, 30, 30)).bg(accent)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        lines.push(Line::from(vec![
            Span::styled(
                if is_sel { "▸ " } else { "  " },
                Style::default().fg(accent),
            ),
            Span::styled(format!("{:<16}", row.label), label_style),
            Span::styled(
                if row.value.chars().count() >= 22 {
                    format!("{}  ", row.value)
                } else {
                    format!("{:<22}", row.value)
                },
                value_style,
            ),
            Span::styled(
                clip(
                    &row.detail,
                    (inner.width as usize)
                        .saturating_sub(2 + 16 + row.value.chars().count().max(22) + 1),
                ),
                detail_style,
            ),
        ]));
    }
    let body = Rect {
        height: inner.height.saturating_sub(2),
        ..inner
    };
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
    let foot = Rect {
        y: inner.y + inner.height.saturating_sub(1),
        height: 1,
        ..inner
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            footer.to_string(),
            Style::default().fg(Color::Gray),
        )))
        .style(Style::default().bg(Color::Rgb(30, 30, 40))),
        foot,
    );
}

/// The settings screen (full screen): this account's settings, then the
/// store-wide ones.
fn draw_settings(f: &mut Frame, app: &App, area: Rect) {
    let settings = app.settings.lock().expect("settings lock");
    let rows = vec![
        MenuRow {
            label: String::new(),
            value: format!("This account ({})", app.active_account),
            detail: String::new(),
        },
        MenuRow {
            label: "canary".into(),
            value: if settings.canary_checks {
                "check (on)".into()
            } else {
                "ignored (off)".into()
            },
            detail: if settings.canary_checks {
                "a late or missing canary is flagged: the home is dead or coerced".into()
            } else {
                "a coerced home will not be flagged; a disclosed seizure still is".into()
            },
        },
        MenuRow {
            label: "pair_history".into(),
            value: settings.pair_history.label().into(),
            detail: "history :pair accept sends to a new device".into(),
        },
        MenuRow {
            label: String::new(),
            value: "This store".into(),
            detail: String::new(),
        },
        MenuRow {
            label: "default account".into(),
            value: if app.global_settings.default_account.is_empty() {
                "main".into()
            } else {
                app.global_settings.default_account.clone()
            },
            detail: "which account a launch opens (:account switches this session only)".into(),
        },
        MenuRow {
            label: "store".into(),
            value: app.accounts_root.display().to_string(),
            detail: "main is this directory; others are accounts/<name>".into(),
        },
    ];
    draw_menu(
        f,
        area,
        "settings",
        "j/k move, Enter changes a value or cycles it, Esc closes. Both files are saved on change.",
        &rows,
        app.settings_selected,
        "Enter change  ·  j/k move  ·  Esc close",
        Color::Cyan,
    );
}

/// The account menu (full screen): every account under the store.
fn draw_accounts(f: &mut Frame, app: &App, area: Rect) {
    let names = crate::keys::account_names(app);
    let mut rows = vec![MenuRow {
        label: String::new(),
        value: "Accounts".into(),
        detail: String::new(),
    }];
    for n in &names {
        let active = *n == app.active_account;
        let default = *n == app.global_settings.default_account;
        let mut tags = Vec::new();
        if active {
            tags.push("this session");
        }
        if default {
            tags.push("default on launch");
        }
        rows.push(MenuRow {
            label: n.clone(),
            value: tags.join(", "),
            detail: if *n == "main" {
                app.accounts_root.display().to_string()
            } else {
                app.accounts_root
                    .join("accounts")
                    .join(n)
                    .display()
                    .to_string()
            },
        });
    }
    draw_menu(
        f,
        area,
        "accounts",
        "One account at a time in this terminal. Switching changes this session only: other terminals keep their own.",
        &rows,
        app.accounts_sel,
        "Enter switch  ·  d launch default  ·  n new account  ·  Esc close",
        Color::LightMagenta,
    );
}

/// The `:view` preview, over the screen: an image painted by the
/// terminal's protocol, or scrollable lines.
fn draw_preview(f: &mut Frame, app: &App, area: Rect) {
    let Some(p) = &app.preview else {
        return;
    };
    f.render_widget(Clear, area);
    match p {
        crate::preview::Preview::Image {
            protocol,
            area: size,
        } => {
            // Only the cells the protocol covers: a larger image is cut
            // at the screen's edge rather than drawn past it.
            let clipped = Rect {
                width: size.width.min(area.width),
                height: size.height.min(area.height),
                ..area
            };
            f.render_widget(ratatui_image::Image::new(protocol), clipped);
        }
        crate::preview::Preview::Lines(lines) => {
            let text = ratatui::text::Text::from(lines.clone());
            f.render_widget(
                Paragraph::new(text)
                    .scroll((app.preview_scroll.min(u16::MAX as usize) as u16, 0))
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(format!(" {} ", app.preview_title)),
                    ),
                area,
            );
        }
    }
}

/// A stable color per peer, from its id: the same contact keeps the same
/// color across runs and across the list and the log.
fn peer_color(id: &str) -> Color {
    const PALETTE: [Color; 8] = [
        Color::LightBlue,
        Color::LightGreen,
        Color::LightYellow,
        Color::LightMagenta,
        Color::LightCyan,
        Color::Green,
        Color::Yellow,
        Color::Magenta,
    ];
    let sum: usize = id
        .bytes()
        .filter(|b| b.is_ascii_hexdigit())
        .map(|b| (b as usize).wrapping_mul(31))
        .sum();
    PALETTE[sum % PALETTE.len()]
}

/// The first `n` characters of `s`, with an ellipsis when cut.
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The recovery entry, full screen: 24 boxes, one word each, the active
/// box outlined. TAB, the arrows or Enter move; words are masked.
fn draw_recover(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Magenta))
        .title(Span::styled(
            " recover ",
            Style::default()
                .fg(Color::LightMagenta)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    let [head, grid] = Layout::vertical([Constraint::Length(3), Constraint::Min(6)]).areas(inner);
    f.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                "Enter your 24-word recovery phrase.",
                Style::default().add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "TAB, the arrows or Enter move between the boxes. Enter on the last one recovers. Esc cancels.",
                Style::default().fg(Color::Gray),
            )),
        ]),
        head,
    );
    const COLS: u16 = 4;
    const ROWS: u16 = 6;
    let cell_w = grid.width / COLS;
    let cell_h = grid.height / ROWS;
    for i in 0..24usize {
        let (r, c) = (i as u16 / COLS, i as u16 % COLS);
        let cell = Rect {
            x: grid.x + c * cell_w,
            y: grid.y + r * cell_h,
            width: cell_w.saturating_sub(1),
            height: cell_h.saturating_sub(1),
        };
        let active = i == app.recover_box;
        let word = &app.recover_words[i];
        let shown = "*".repeat(word.chars().count());
        let border = if active {
            Style::default().fg(Color::LightMagenta)
        } else if word.is_empty() {
            Style::default().fg(Color::DarkGray)
        } else {
            Style::default().fg(Color::Green)
        };
        let line = if active { format!("{shown}█") } else { shown };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                line,
                Style::default().fg(Color::White),
            )))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(border)
                    .title(format!(" {} ", i + 1)),
            ),
            cell,
        );
    }
}

/// The recovery phrase this session holds, numbered, with its actions:
/// shown only on an explicit request and stored nowhere.
fn draw_phrase(f: &mut Frame, app: &App, area: Rect) {
    let Some(phrase) = &app.held_phrase else {
        return;
    };
    let mut lines = vec![
        Line::from(Span::styled(
            "Your recovery phrase",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    for (row, chunk) in phrase
        .split_whitespace()
        .collect::<Vec<_>>()
        .chunks(4)
        .enumerate()
    {
        let cells: Vec<String> = chunk
            .iter()
            .enumerate()
            .map(|(i, w)| format!("{:>2}. {:<14}", row * 4 + i + 1, w))
            .collect();
        lines.push(Line::from(format!(" {}", cells.join(" "))));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Write it on paper. Anyone with it can take the account over.",
        Style::default().fg(Color::Yellow),
    )));
    lines.push(Line::from(Span::styled(
        "c copies it  ·  s saves it as a text file  ·  Esc closes",
        Style::default().fg(Color::Gray),
    )));
    let w = area.width.saturating_sub(8).min(80);
    let h = (lines.len() as u16 + 2).min(area.height);
    let box_area = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 3,
        width: w,
        height: h,
    };
    f.render_widget(Clear, box_area);
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title(" recovery phrase "),
        ),
        box_area,
    );
}
