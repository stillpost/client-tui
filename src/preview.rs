//! File previews for `:view`, the way a file manager shows them: images
//! inline, video and PDF as a rendered first frame, Markdown styled,
//! code (LaTeX included) syntax-highlighted, directories listed, and
//! anything else as text or a hex dump.
//!
//! **Images.** The terminal's own graphics protocol is used when it has
//! one (kitty, including Ghostty and kitty itself; sixel; iTerm2, which
//! Warp answers), detected by [`ratatui_image::picker::Picker`], with
//! Unicode half-blocks as the fallback everywhere else. Font size is
//! queried too, so the image is sized in cells.
//!
//! **Video and PDF** need an external tool to turn a frame into an
//! image, as yazi does: `ffmpeg` for video, `pdftoppm` (poppler) for
//! PDF. When the tool is missing the preview says so instead of
//! failing silently.
//!
//! **Markdown** is parsed (CommonMark, with the GFM extensions) and
//! styled: headings, emphasis, lists, quotes, links with their target,
//! rules, and code fences highlighted by language.
//!
//! **Code and text** are highlighted with syntect's native syntaxes
//! (Rust, Python, C, TeX, and the rest of Sublime's default set) under
//! a dark theme. LaTeX shows its source highlighted: rendering it
//! would mean running TeX, and this preview never executes a file.

use std::path::Path;
use std::sync::OnceLock;

use image::DynamicImage;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui_image::picker::Picker;
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, ThemeSet};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

/// A file's preview: an image to paint, or lines to show (scrollable).
pub enum Preview {
    Image {
        protocol: ratatui_image::protocol::Protocol,
        area: Rect,
    },
    Lines(Vec<Line<'static>>),
}

/// The largest text file read whole; the rest is cut with a note.
const MAX_TEXT: u64 = 256 * 1024;

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn has_tool(tool: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let p = dir.join(tool);
            p.is_file()
        })
    })
}

fn notice(text: impl Into<String>) -> Preview {
    Preview::Lines(vec![
        Line::from(Span::styled(
            text.into(),
            Style::default().fg(Color::Yellow),
        )),
        Line::from(Span::styled(
            "Esc closes",
            Style::default().fg(Color::DarkGray),
        )),
    ])
}

/// A preview of `path` for the terminal behind `picker`.
pub fn make(path: &Path, picker: &mut Option<Picker>) -> Result<Preview, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Ok(directory(path));
    }
    let ext = extension(path);
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff" | "avif" => {
            let img = open_image(path)?;
            image_preview(img, picker)
        }
        "mp4" | "mkv" | "mov" | "webm" | "avi" | "m4v" | "wmv" | "flv" | "mpg" | "mpeg" => {
            if !has_tool("ffmpeg") {
                return Ok(notice(
                    "video preview needs ffmpeg (install it, or open the file elsewhere)",
                ));
            }
            let frame = temp_path("mp4", "png");
            let status = std::process::Command::new("ffmpeg")
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(path)
                .args(["-frames:v", "1"])
                .arg(&frame)
                .status();
            match status {
                Ok(st) if st.success() => match open_image(&frame) {
                    Ok(img) => image_preview(img, picker),
                    Err(e) => Ok(notice(format!("no frame could be read: {e}"))),
                },
                _ => Ok(notice("no frame could be extracted from this video")),
            }
        }
        "pdf" => {
            if !has_tool("pdftoppm") {
                return Ok(notice("PDF preview needs pdftoppm (poppler)"));
            }
            let prefix = temp_path("pdf", "page");
            let status = std::process::Command::new("pdftoppm")
                .args(["-png", "-f", "1", "-l", "1", "-r", "80"])
                .arg(path)
                .arg(&prefix)
                .status();
            let rendered = std::fs::read_dir(prefix.parent().unwrap_or(Path::new(".")))
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .find(|p| {
                    p.file_name()
                        .map(|n| {
                            n.to_string_lossy().starts_with(&format!(
                                "{}.",
                                prefix.file_name().unwrap().to_string_lossy()
                            ))
                        })
                        .unwrap_or(false)
                });
            match (status, rendered) {
                (Ok(st), Some(png)) if st.success() => image_preview(open_image(&png)?, picker),
                _ => Ok(notice("the first page could not be rendered")),
            }
        }
        "md" | "markdown" | "mdx" => Ok(Preview::Lines(markdown(&read_text(path)?))),
        _ if meta.len() == 0 => Ok(Preview::Lines(vec![Line::from("(empty file)")])),
        _ => {
            let raw = std::fs::read(path).map_err(|e| e.to_string())?;
            let cut = raw.len().min(MAX_TEXT as usize);
            let slice = &raw[..cut];
            let looks_binary = slice.iter().take(1024).any(|b| *b == 0);
            if !looks_binary {
                let text = String::from_utf8_lossy(slice);
                let mut lines = highlight(&text, &ext);
                if raw.len() > cut {
                    lines.push(Line::from(Span::styled(
                        "... (cut at 256 KiB)",
                        Style::default().fg(Color::DarkGray),
                    )));
                }
                Ok(Preview::Lines(lines))
            } else {
                Ok(Preview::Lines(hexdump(slice)))
            }
        }
    }
}

fn open_image(path: &Path) -> Result<DynamicImage, String> {
    image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())
}

fn read_text(path: &Path) -> Result<String, String> {
    let raw = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn temp_path(tag: &str, ext: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "stillpost-{tag}-{}-{}.{ext}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ))
}

/// The image as a terminal protocol, sized in cells over the font size.
fn image_preview(img: DynamicImage, picker: &mut Option<Picker>) -> Result<Preview, String> {
    let picker = picker.get_or_insert_with(|| {
        Picker::from_query_stdio().unwrap_or_else(|_| Picker::from_fontsize((10, 20)))
    });
    let (fw, fh) = picker.font_size();
    let area = Rect::new(
        0,
        0,
        img.width().div_ceil(fw as u32).min(u16::MAX as u32) as u16,
        img.height().div_ceil(fh as u32).min(u16::MAX as u32) as u16,
    );
    let protocol = picker
        .new_protocol(img, area, ratatui_image::Resize::Fit(None))
        .map_err(|e| e.to_string())?;
    Ok(Preview::Image { protocol, area })
}

fn directory(path: &Path) -> Preview {
    let mut entries: Vec<_> = std::fs::read_dir(path)
        .map(|it| it.flatten().collect())
        .unwrap_or_default();
    entries.sort_by_key(|e| e.file_name());
    let mut lines = vec![Line::from(Span::styled(
        format!("{}", path.display()),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))];
    for e in entries.into_iter().take(500) {
        let meta = e.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let (name, color) = if is_dir {
            (format!("{}/", e.file_name().to_string_lossy()), Color::Blue)
        } else {
            (e.file_name().to_string_lossy().into_owned(), Color::Reset)
        };
        let size = meta.map(|m| m.len()).unwrap_or(0);
        lines.push(Line::from(vec![
            Span::styled(name, Style::default().fg(color)),
            Span::styled(
                if is_dir {
                    String::new()
                } else {
                    format!("  {size} B")
                },
                Style::default().fg(Color::DarkGray),
            ),
        ]));
    }
    Preview::Lines(lines)
}

fn hexdump(bytes: &[u8]) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for (i, row) in bytes.chunks(16).enumerate() {
        let hex: Vec<String> = row.iter().map(|b| format!("{b:02x}")).collect();
        let ascii: String = row
            .iter()
            .map(|b| {
                if b.is_ascii_graphic() || *b == b' ' {
                    *b as char
                } else {
                    '.'
                }
            })
            .collect();
        out.push(Line::from(vec![
            Span::styled(
                format!("{:08x}  ", i * 16),
                Style::default().fg(Color::DarkGray),
            ),
            Span::styled(
                format!("{:<48}", hex.join(" ")),
                Style::default().fg(Color::Green),
            ),
            Span::styled(ascii, Style::default().fg(Color::Gray)),
        ]));
    }
    out
}

fn syntaxes() -> &'static SyntaxSet {
    static S: OnceLock<SyntaxSet> = OnceLock::new();
    S.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn themes() -> &'static ThemeSet {
    static T: OnceLock<ThemeSet> = OnceLock::new();
    T.get_or_init(ThemeSet::load_defaults)
}

fn to_style(st: syntect::highlighting::Style) -> Style {
    let f = st.foreground;
    let mut style = Style::default().fg(Color::Rgb(f.r, f.g, f.b));
    if st.font_style.contains(FontStyle::BOLD) {
        style = style.add_modifier(Modifier::BOLD);
    }
    if st.font_style.contains(FontStyle::ITALIC) {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if st.font_style.contains(FontStyle::UNDERLINE) {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    style
}

/// Syntax-highlights `text`, choosing the syntax by file extension or,
/// failing that, by the fence language name. Unknown languages are
/// plain text, never an error.
fn highlight(text: &str, lang: &str) -> Vec<Line<'static>> {
    let ss = syntaxes();
    let lang = lang.trim_start_matches('.');
    let syntax = ss
        .find_syntax_by_extension(lang)
        .or_else(|| ss.find_syntax_by_token(lang))
        .unwrap_or_else(|| ss.find_syntax_plain_text());
    let theme = &themes().themes["base16-ocean.dark"];
    let mut h = HighlightLines::new(syntax, theme);
    let mut out = Vec::new();
    for line in LinesWithEndings::from(text) {
        let ranges = h.highlight_line(line, ss).unwrap_or_default();
        let spans: Vec<Span> = ranges
            .into_iter()
            .map(|(st, text)| {
                Span::styled(
                    text.trim_end_matches(['\n', '\r']).to_string(),
                    to_style(st),
                )
            })
            .filter(|s| !s.content.is_empty())
            .collect();
        out.push(Line::from(spans));
    }
    out
}

/// Renders CommonMark (with GFM extensions) as styled lines, code
/// fences highlighted by their language.
fn markdown(src: &str) -> Vec<Line<'static>> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);
    let mut m = Md {
        out: Vec::new(),
        cur: Vec::new(),
        lists: Vec::new(),
        quote: 0,
        link: None,
        code: None,
    };
    for ev in Parser::new_ext(src, opts) {
        m.event(ev);
    }
    m.flush();
    if m.out.is_empty() {
        m.out.push(Line::from("(empty)"));
    }
    m.out
}

struct Md {
    out: Vec<Line<'static>>,
    cur: Vec<Span<'static>>,
    /// Open lists: their next number, `None` for bullets.
    lists: Vec<Option<u64>>,
    quote: usize,
    link: Option<String>,
    /// An open fenced code block: its language and text so far.
    code: Option<(String, String)>,
}

impl Md {
    fn flush(&mut self) {
        if self.cur.is_empty() {
            return;
        }
        let mut spans = Vec::new();
        if self.quote > 0 {
            spans.push(Span::styled(
                "> ".repeat(self.quote),
                Style::default().fg(Color::DarkGray),
            ));
        }
        spans.append(&mut self.cur);
        self.out.push(Line::from(spans));
    }

    fn style_for_heading(level: u8) -> Style {
        let color = match level {
            1 => Color::LightMagenta,
            2 => Color::LightBlue,
            3 => Color::Cyan,
            _ => Color::Gray,
        };
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }

    fn event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => {
                if let Some((_, buf)) = &mut self.code {
                    buf.push_str(&t);
                    return;
                }
                let style = if self.link.is_some() {
                    Style::default()
                        .fg(Color::LightBlue)
                        .add_modifier(Modifier::UNDERLINED)
                } else {
                    Style::default()
                };
                self.cur.push(Span::styled(t.into_string(), style));
            }
            Event::Code(t) => self.cur.push(Span::styled(
                format!("`{t}`"),
                Style::default().fg(Color::Yellow),
            )),
            Event::SoftBreak => self.cur.push(Span::raw(" ")),
            Event::HardBreak => self.flush(),
            Event::Rule => {
                self.flush();
                self.out.push(Line::from(Span::styled(
                    "─".repeat(40),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            Event::Html(h) | Event::InlineHtml(h) => self.cur.push(Span::styled(
                h.into_string(),
                Style::default().fg(Color::DarkGray),
            )),
            Event::TaskListMarker(done) => self.cur.push(Span::styled(
                if done { "[x] " } else { "[ ] " },
                Style::default().fg(Color::Green),
            )),
            Event::InlineMath(t) => self.cur.push(Span::styled(
                format!("${t}$"),
                Style::default().fg(Color::LightGreen),
            )),
            Event::DisplayMath(t) => {
                self.flush();
                self.out.push(Line::from(Span::styled(
                    format!("  {t}"),
                    Style::default().fg(Color::LightGreen),
                )));
            }
            Event::FootnoteReference(_) => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { level, .. } => {
                self.flush();
                self.cur.push(Span::styled(
                    String::new(),
                    Self::style_for_heading(level as u8),
                ));
            }
            Tag::BlockQuote(_) => self.quote += 1,
            Tag::CodeBlock(kind) => {
                self.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(first) => self.lists.push(first),
            Tag::Item => {
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}. ");
                        *n += 1;
                        m
                    }
                    _ => "• ".to_string(),
                };
                self.flush();
                self.cur
                    .push(Span::styled(marker, Style::default().fg(Color::Cyan)));
            }
            Tag::Emphasis => self.cur.push(Span::styled(
                String::new(),
                Style::default().add_modifier(Modifier::ITALIC),
            )),
            Tag::Strong => self.cur.push(Span::styled(
                String::new(),
                Style::default().add_modifier(Modifier::BOLD),
            )),
            Tag::Strikethrough => self.cur.push(Span::styled(
                String::new(),
                Style::default().add_modifier(Modifier::CROSSED_OUT),
            )),
            Tag::Link { dest_url, .. } => self.link = Some(dest_url.to_string()),
            Tag::Image { dest_url, .. } => {
                self.cur.push(Span::styled(
                    format!("[image: {dest_url}]"),
                    Style::default().fg(Color::LightBlue),
                ));
            }
            Tag::Table(_) | Tag::TableHead | Tag::TableRow | Tag::TableCell => {}
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Item => self.flush(),
            TagEnd::Heading(_) => {
                self.flush();
                self.out.push(Line::from(""));
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                if let Some((lang, code)) = self.code.take() {
                    let hl = highlight(&code, &lang);
                    self.out.extend(hl);
                }
            }
            TagEnd::List(_) => {
                self.lists.pop();
                self.flush();
            }
            TagEnd::Link => {
                if let Some(url) = self.link.take() {
                    self.cur.push(Span::styled(
                        format!(" <{url}>"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
            }
            TagEnd::TableCell => self.cur.push(Span::raw(" │ ")),
            TagEnd::TableRow | TagEnd::TableHead => self.flush(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_is_styled_and_fences_are_highlighted() {
        let lines = markdown(
            "# Title\n\nSome **bold** and `code` and a [link](https://x.example).\n\n```rust\nfn main() {}\n```\n\n- one\n- two\n",
        );
        let all: String = lines.iter().map(|l| l.to_string()).collect();
        assert!(all.contains("Title"));
        assert!(all.contains("bold"));
        assert!(all.contains("https://x.example"));
        assert!(all.contains("one") && all.contains("two"));
        let heading = lines
            .iter()
            .find(|l| l.to_string().contains("Title"))
            .unwrap();
        assert!(
            heading
                .spans
                .iter()
                .any(|s| s.style.fg == Some(Color::LightMagenta))
        );
        // The Rust fence is in color, not plain.
        let code = lines
            .iter()
            .find(|l| l.to_string().contains("fn main"))
            .unwrap();
        assert!(
            code.spans
                .iter()
                .any(|s| matches!(s.style.fg, Some(Color::Rgb(..))))
        );
    }

    #[test]
    fn code_is_highlighted_by_extension() {
        let lines = highlight("fn main() { let x = 1; }\n// hi\n", "rs");
        assert_eq!(lines.len(), 2);
        let colors: std::collections::BTreeSet<_> = lines
            .iter()
            .flat_map(|l| {
                l.spans.iter().filter_map(|s| match s.style.fg {
                    Some(Color::Rgb(r, g, b)) => Some((r, g, b)),
                    _ => None,
                })
            })
            .collect();
        assert!(
            colors.len() > 2,
            "keywords, numbers and comments differ: {colors:?}"
        );
        // Unknown languages are plain text, never an error.
        assert!(!highlight("hello", "no-such-language").is_empty());
    }

    #[test]
    fn directories_and_binaries_preview() {
        let dir = std::env::temp_dir().join(format!("stillpost-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();
        let mut picker = None;
        let Preview::Lines(lines) = make(&dir, &mut picker).unwrap() else {
            panic!("a directory is lines");
        };
        let all: String = lines.iter().map(|l| l.to_string()).collect();
        assert!(all.contains("sub/") && all.contains("a.txt"));
        // Binary: a NUL byte makes it a hex dump.
        std::fs::write(dir.join("bin"), [0u8, 1, 2, 0xff, b'A']).unwrap();
        let Preview::Lines(lines) = make(&dir.join("bin"), &mut picker).unwrap() else {
            panic!("binary is lines");
        };
        let all: String = lines.iter().map(|l| l.to_string()).collect();
        assert!(all.contains("00000000") && all.contains("00 01 02 ff 41"));
        // A missing file is an error with its path.
        assert!(make(&dir.join("nope"), &mut picker).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_image_previews_as_an_image() {
        let path = temp_path("test", "png");
        let img = image::RgbImage::from_pixel(20, 10, image::Rgb([255, 0, 0]));
        img.save(&path).unwrap();
        let mut picker = Some(Picker::from_fontsize((10, 20)));
        match make(&path, &mut picker).unwrap() {
            Preview::Image { area, .. } => assert_eq!((area.width, area.height), (2, 1)),
            Preview::Lines(_) => panic!("an image is an image"),
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn latex_source_is_highlighted() {
        let src = "\\documentclass{article}\n\\begin{document}\n$x^2$\n\\end{document}\n";
        let lines = highlight(src, "tex");
        assert!(lines.len() >= 3, "{} lines", lines.len());
        assert!(
            lines
                .iter()
                .any(|l| l.to_string().contains("documentclass"))
        );
    }
}
