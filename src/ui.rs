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
    if app.mode == Mode::Command {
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
    // the commonest terminals with the hex and the note below it.
    let art = crate::codes::contact_code_art(&code, 18);
    let hex = crate::codes::contact_code_hex(&code);
    // Two 64-character lines, so nothing clips and copying is easy.
    let hex_lines = format!("{}\n{}", &hex[..64], &hex[64..]);
    let text = format!(
        "{art}\n{hex_lines}\n\nEsc closes. A peer pastes the hex, or photographs\nthis art with the Android client when it lands.\n"
    );
    let art_lines = art.lines().count() as u16 + 6;
    let box_area = centered_fixed(area, 60, art_lines.min(area.height));
    let para = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("this account's contact code")
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .alignment(Alignment::Left);
    f.render_widget(Clear, box_area);
    f.render_widget(para, box_area);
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
fn centered_fixed(outer: Rect, percent_x: u16, height: u16) -> Rect {
    let free = outer.height.saturating_sub(height);
    let top = free / 2;
    let box_area = Rect {
        x: outer.x,
        y: outer.y + top,
        width: outer.width,
        height,
    };
    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(box_area);
    horizontal[1]
}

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

/// The settings overlay: one row per setting, the selected one marked.
fn draw_settings(f: &mut Frame, app: &mut App, area: Rect) {
    let mut rows = app.settings.lock().expect("settings lock").rows();
    // The one store-wide row: which account a launch opens.
    rows.push((
        "default account",
        format!(
            "{} (opened on launch; :account switches this session only)",
            if app.global_settings.default_account.is_empty() {
                "main".to_string()
            } else {
                app.global_settings.default_account.clone()
            }
        ),
    ));
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .map(|(i, (key, value))| {
            let mark = if i == app.settings_selected {
                "▸ "
            } else {
                "  "
            };
            Line::from(format!("{mark}{key:<14} {value}"))
        })
        .collect();
    let mut all = vec![Line::from(
        "Settings (j/k select, Enter changes, Esc closes)",
    )];
    all.push(Line::from(""));
    all.extend(lines);
    let w = area.width.min(80);
    let h = (all.len() as u16 + 4).min(area.height);
    let box_area = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, box_area);
    f.render_widget(
        Paragraph::new(all)
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(" settings ")),
        box_area,
    );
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
