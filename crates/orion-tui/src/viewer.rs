//! Full-window view of an attachment, for `o` in the attachment list: the
//! text of a PDF, placed as on the page, or an image. Nothing is written to
//! disk: `pdftotext` gets the PDF on its standard input.

use std::io::{Read, Write};
use std::ops::Range;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use image::ImageFormat;
use ratatui::text::Line;
use ratatui_image::picker::Picker;
use ratatui_image::protocol::StatefulProtocol;

use orion_core::model::Attachment;

use crate::keys::Action;

const TIMEOUT: Duration = Duration::from_secs(30);
/// Text beyond this is an error (a hostile PDF), not something to read.
const MAX_TEXT: u64 = 32 * 1024 * 1024;
/// Columns a sideways step moves.
const STEP: usize = 8;

/// What the viewer can show; anything else goes to `open_command`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Image,
}

impl Kind {
    /// Mail programs often send files as `application/octet-stream`, and not
    /// every image can be decoded (SVG, HEIC), so the content decides. A PDF
    /// can only be shown if `pdftotext` is installed.
    pub fn of(a: &Attachment, pdftotext: bool) -> Option<Kind> {
        let start = &a.data[..a.data.len().min(1024)];
        let unnamed = a.mime == "application/octet-stream";
        // AVIF says it can be read, but only with a C library Orion lacks.
        let decodes = |f: ImageFormat| f.reading_enabled() && f != ImageFormat::Avif;
        if a.mime == "application/pdf" || start.windows(5).any(|w| w == b"%PDF-") {
            pdftotext.then_some(Kind::Pdf)
        } else if (a.is_image() || unnamed) && image::guess_format(start).is_ok_and(decodes) {
            Some(Kind::Image)
        } else {
            None
        }
    }

    /// Slow (a program, a big JPEG): not for the UI thread.
    pub fn load(self, data: &[u8]) -> Result<Loaded, String> {
        match self {
            Kind::Pdf => pdf_text(data).map(Loaded::Text),
            Kind::Image => image::load_from_memory(data).map(Loaded::Image).map_err(|e| format!("could not decode the image: {e}")),
        }
    }
}

pub enum Loaded {
    Text(PageText),
    Image(image::DynamicImage),
}

#[derive(Debug, Default, PartialEq)]
pub struct PageText {
    pub lines: Vec<String>,
    /// The line with each page's heading; empty if there is only one page.
    pub pages: Vec<usize>,
    /// Columns of the widest line.
    width: usize,
    /// What `pdftotext` complained about although it produced text.
    pub warning: Option<String>,
}

impl PageText {
    /// From `pdftotext` output, where a form feed ends each page.
    fn new(out: &str, warning: Option<String>) -> Result<Self, String> {
        if out.trim().is_empty() {
            return Err("this PDF has no text (probably a scan): press o to open it in another program".into());
        }
        let pages: Vec<&str> = out.strip_suffix('\x0c').unwrap_or(out).split('\x0c').collect();
        let mut text = PageText { warning, ..Default::default() };
        for (i, page) in pages.iter().enumerate() {
            if pages.len() > 1 {
                text.pages.push(text.lines.len());
                text.lines.push(format!("── page {} of {} ──", i + 1, pages.len()));
            }
            text.lines.extend(page.trim_end().lines().map(|l| l.chars().filter(|c| !c.is_control()).collect::<String>()));
        }
        text.width = text.lines.iter().map(|l| Line::raw(l.as_str()).width()).max().unwrap_or(0);
        Ok(text)
    }
}

/// The text of a PDF with its layout kept (columns, tables).
fn pdf_text(data: &[u8]) -> Result<PageText, String> {
    let mut child = Command::new("pdftotext")
        .args(["-layout", "-enc", "UTF-8", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run pdftotext: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped");
    let (stdout, stderr) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    std::thread::scope(|s| {
        let written = s.spawn(move || stdin.write_all(data));
        let (out, err) = (s.spawn(|| read_capped(stdout)), s.spawn(|| read_capped(stderr)));
        let status = crate::snapshot::wait(&mut child, "pdftotext", TIMEOUT);
        let written = written.join().expect("writer");
        let out = out.join().expect("reader").map_err(|e| format!("pdftotext: {e}"))?;
        let err = err.join().expect("reader").map_err(|e| format!("pdftotext: {e}"))?;
        let status = status?;
        if out.len() as u64 > MAX_TEXT {
            return Err(format!("this PDF has more than {} MB of text", MAX_TEXT >> 20));
        }
        let complaint = first_line(&err);
        if !status.success() {
            return Err(format!("pdftotext failed ({status}): {}", complaint.unwrap_or_else(|| "no message".into())));
        }
        written.map_err(|e| format!("pdftotext did not read the whole PDF: {e}"))?;
        PageText::new(&String::from_utf8_lossy(&out), complaint)
    })
}

/// Past the limit the pipe closes, which ends the program writing to it.
fn read_capped(pipe: impl Read) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    pipe.take(MAX_TEXT + 1).read_to_end(&mut out)?;
    Ok(out)
}

/// The first line a program printed that says something.
pub fn first_line(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().filter(|c| !c.is_control()).collect())
}

pub enum Content {
    Loading,
    Failed(String),
    Text(PageText),
    Image { state: Box<StatefulProtocol>, size: (u32, u32) },
}

pub struct Viewer {
    /// Tells this file's result from that of one closed before it was ready.
    pub ticket: u64,
    pub file: Arc<Attachment>,
    pub content: Content,
    /// First line and column shown.
    pub y: usize,
    pub x: usize,
    /// Lines and columns that fit: set when drawing.
    height: u16,
    width: u16,
    /// The search being typed.
    pub typing: Option<String>,
    /// The search in force, the lines that have it, and the current one.
    needle: String,
    hits: Vec<usize>,
    hit: usize,
}

impl Viewer {
    pub fn new(ticket: u64, file: Arc<Attachment>) -> Self {
        Viewer { ticket, file, content: Content::Loading, y: 0, x: 0, height: 1, width: 1, typing: None, needle: String::new(), hits: Vec::new(), hit: 0 }
    }

    pub fn loaded(&mut self, result: Result<Loaded, String>, picker: Option<&Picker>) {
        self.content = match (result, picker) {
            (Ok(Loaded::Text(t)), _) => Content::Text(t),
            (Ok(Loaded::Image(img)), Some(p)) => {
                let size = (img.width(), img.height());
                Content::Image { state: Box::new(p.new_resize_protocol(img)), size }
            }
            (Ok(Loaded::Image(_)), None) => Content::Failed("images are turned off (image_protocol = \"none\" in [ui])".into()),
            (Err(e), _) => Content::Failed(e),
        };
    }

    fn text(&self) -> Option<&PageText> {
        match &self.content {
            Content::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Fits the position to the window, which may have changed size.
    pub fn fit(&mut self, width: u16, height: u16) {
        (self.width, self.height) = (width.max(1), height.max(1));
        let (lines, columns) = self.text().map_or((0, 0), |t| (t.lines.len(), t.width));
        self.y = self.y.min(lines.saturating_sub(self.height as usize));
        self.x = self.x.min(columns.saturating_sub(self.width as usize));
    }

    pub fn scroll(&mut self, delta: isize) {
        self.y = self.y.saturating_add_signed(delta);
        self.fit(self.width, self.height);
    }

    /// What the title says after the name: the pages, the columns if they do
    /// not all fit, and the search.
    pub fn position(&self) -> String {
        let mut out = String::new();
        if let Content::Image { size: (w, h), .. } = self.content {
            out = format!(" · {w}×{h}");
        }
        let Some(t) = self.text() else { return out };
        if !t.pages.is_empty() {
            let page = |line: usize| t.pages.partition_point(|&p| p <= line);
            let (first, last) = (page(self.y), page(self.y + self.height as usize - 1));
            let shown = if first == last { first.to_string() } else { format!("{first}–{last}") };
            out += &format!(" · page {shown}/{}", t.pages.len());
        }
        if t.width > self.width as usize {
            out += &format!(" · columns {}–{} of {}", self.x + 1, self.x + self.width as usize, t.width);
        }
        if !self.needle.is_empty() {
            out += &match self.hits.len() {
                0 => format!(" · “{}” not found", self.needle),
                n => format!(" · “{}” {} of {n} lines", self.needle, self.hit + 1),
            };
        }
        out
    }

    /// The lines that fit: text, matches, and whether it is a page heading.
    pub fn shown(&self) -> impl Iterator<Item = (&str, Vec<Range<usize>>, bool)> {
        let text = self.text().into_iter();
        text.flat_map(|t| {
            let end = t.lines.len().min(self.y + self.height as usize);
            (self.y..end).map(|i| (t.lines[i].as_str(), self.matches(i), t.pages.binary_search(&i).is_ok()))
        })
    }

    /// The matches in a line; page headings are not part of the PDF.
    fn matches(&self, line: usize) -> Vec<Range<usize>> {
        match self.text() {
            Some(t) if t.pages.binary_search(&line).is_err() => find_all(&t.lines[line], &self.needle),
            _ => Vec::new(),
        }
    }

    fn search(&mut self, needle: String) {
        self.needle = needle;
        let lines = self.text().map_or(0, |t| t.lines.len());
        self.hits = (0..lines).filter(|&l| !self.matches(l).is_empty()).collect();
        // The first one from here on, or else from the top.
        let next = self.hits.partition_point(|&l| l < self.y);
        self.hit = if next < self.hits.len() { next } else { 0 };
        self.show_hit();
    }

    fn show_hit(&mut self) {
        let Some(&line) = self.hits.get(self.hit) else { return }; // the title says "not found"
        let (width, height) = (self.width as usize, self.height as usize);
        if line < self.y || line >= self.y + height {
            self.y = line.saturating_sub(height / 3);
        }
        let (Some(t), Some(m)) = (self.text(), self.matches(line).into_iter().next()) else { return };
        let columns = |end: usize| Line::raw(&t.lines[line][..end]).width();
        let (from, to) = (columns(m.start), columns(m.end));
        if from < self.x || to > self.x + width {
            self.x = from.saturating_sub(width / 3);
        }
        self.fit(self.width, self.height);
    }

    pub fn paste(&mut self, line: &str) {
        let Some(typed) = &mut self.typing else { return }; // nothing is being typed
        typed.push_str(line);
    }

    /// Returns whether the viewer stays open. `action` is what the key does
    /// elsewhere: moving works with the user's own keys.
    pub fn on_key(&mut self, ev: &KeyEvent, action: Option<Action>) -> bool {
        let plain = !ev.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if let Some(typed) = &mut self.typing {
            match ev.code {
                KeyCode::Esc => self.typing = None,
                KeyCode::Enter => {
                    let needle = std::mem::take(typed);
                    self.typing = None;
                    self.search(needle);
                }
                KeyCode::Backspace => {
                    typed.pop();
                }
                KeyCode::Char(c) if plain => typed.push(c),
                _ => {}
            }
            return true;
        }
        let page = self.height.saturating_sub(2).max(1) as isize;
        let hits = self.hits.len();
        match ev.code {
            KeyCode::Esc => return false,
            KeyCode::Char('q') if plain => return false,
            KeyCode::Char('/') if self.text().is_some() => self.typing = Some(String::new()),
            KeyCode::Char('n') if plain && hits > 0 => {
                self.hit = (self.hit + 1) % hits;
                self.show_hit();
            }
            KeyCode::Char('N') if plain && hits > 0 => {
                self.hit = (self.hit + hits - 1) % hits;
                self.show_hit();
            }
            KeyCode::Left | KeyCode::Char('h') if plain => self.x = self.x.saturating_sub(STEP),
            KeyCode::Right | KeyCode::Char('l') if plain => {
                self.x += STEP;
                self.fit(self.width, self.height);
            }
            _ => match action {
                Some(Action::Quit) => return false,
                Some(Action::Down) => self.scroll(1),
                Some(Action::Up) => self.scroll(-1),
                Some(Action::PageDown) => self.scroll(page),
                Some(Action::PageUp) => self.scroll(-page),
                Some(Action::Top) => self.scroll(isize::MIN),
                Some(Action::Bottom) => self.scroll(isize::MAX),
                _ => {}
            },
        }
        true
    }
}

/// Where `needle` is in `line` (bytes), ignoring case.
fn find_all(line: &str, needle: &str) -> Vec<Range<usize>> {
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let needle: Vec<char> = needle.chars().map(lower).collect();
    let chars: Vec<(usize, char)> = line.char_indices().map(|(i, c)| (i, lower(c))).collect();
    let mut found = Vec::new();
    let mut i = 0;
    while !needle.is_empty() && i + needle.len() <= chars.len() {
        if chars[i..i + needle.len()].iter().map(|c| c.1).eq(needle.iter().copied()) {
            let end = chars.get(i + needle.len()).map_or(line.len(), |c| c.0);
            found.push(chars[i].0..end);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    found
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A PDF with one line of text per item at (x, y, text), one list per page.
    pub fn pdf(pages: &[&[(u32, u32, &str)]]) -> Vec<u8> {
        let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
        let mut objects = vec![
            "<</Type/Catalog/Pages 2 0 R>>".to_string(),
            format!("<</Type/Pages/Kids[{}]/Count {}>>", kids.join(" "), pages.len()),
            "<</Type/Font/Subtype/Type1/BaseFont/Courier>>".to_string(),
        ];
        for (i, page) in pages.iter().enumerate() {
            let text: String = page.iter().map(|(x, y, s)| format!("BT /F 10 Tf {x} {y} Td ({s}) Tj ET\n")).collect();
            objects.push(format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 2000 800]/Resources<</Font<</F 3 0 R>>>>/Contents {} 0 R>>", 5 + 2 * i));
            objects.push(format!("<</Length {}>>stream\n{text}\nendstream", text.len() + 1));
        }
        let mut out = String::from("%PDF-1.4\n");
        let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        for (i, o) in objects.iter().enumerate() {
            xref += &format!("{:010} 00000 n \n", out.len());
            out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let start = out.len();
        out += &format!("{xref}trailer<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n", objects.len() + 1);
        out.into_bytes()
    }

    pub fn has_pdftotext() -> bool {
        let found = crate::on_path("pdftotext");
        if !found {
            eprintln!("pdftotext not installed: test skipped");
        }
        found
    }

    fn attachment(mime: &str, data: &[u8]) -> Attachment {
        Attachment { name: "x".into(), mime: mime.into(), inline: false, content_id: None, data: data.to_vec() }
    }

    #[test]
    fn the_content_decides_what_is_shown() {
        let png = b"\x89PNG\r\n\x1a\n....";
        let kind = |mime: &str, data: &[u8]| Kind::of(&attachment(mime, data), true);
        assert_eq!(kind("application/pdf", b"broken"), Some(Kind::Pdf));
        assert_eq!(kind("application/octet-stream", b"\n%PDF-1.7"), Some(Kind::Pdf));
        assert_eq!(kind("application/octet-stream", png), Some(Kind::Image));
        assert_eq!(kind("image/jpg", b"\xff\xd8\xff\xe0"), Some(Kind::Image), "a common wrong name");
        assert_eq!(kind("image/svg+xml", b"<svg/>"), None, "cannot be decoded");
        assert_eq!(kind("image/avif", b"\0\0\0\x20ftypavif\0\0\0\0"), None, "cannot be decoded");
        assert_eq!(kind("text/plain", b"BM is how a bitmap starts"), None);
        assert_eq!(Kind::of(&attachment("application/pdf", b"%PDF-1.7"), false), None, "no pdftotext");
        assert_eq!(Kind::of(&attachment("image/png", png), false), Some(Kind::Image), "needs no pdftotext");
    }

    #[test]
    fn pdf_columns_stay_aligned() {
        if !has_pdftotext() {
            return;
        }
        let text = pdf_text(&pdf(&[&[(50, 700, "Item"), (300, 700, "Price"), (50, 680, "A much longer name"), (300, 680, "12.50")]])).unwrap();
        let column = |s: &str| text.lines.iter().find_map(|l| l.find(s)).expect(s);
        assert_eq!(column("Price"), column("12.50"), "{:?}", text.lines);
        assert!(text.pages.is_empty(), "one page needs no heading");
        assert_eq!(text.warning, None);
    }

    #[test]
    fn what_cannot_be_read_says_why() {
        if !has_pdftotext() {
            return;
        }
        let err = pdf_text(&pdf(&[&[]])).unwrap_err();
        assert!(err.contains("no text (probably a scan): press o "), "{err}");
        let err = pdf_text(b"%PDF-1.4 cut").unwrap_err();
        assert!(err.starts_with("pdftotext failed (exit status: 1): Syntax"), "{err}");
        let Err(err) = Kind::Image.load(b"\x89PNG\r\n\x1a\n") else { panic!("decoded nothing") };
        assert!(err.starts_with("could not decode the image"), "{err}");
    }

    #[test]
    fn output_is_cleaned() {
        let t = PageText::new("a\x1b[31mb\n\n\n\x0cc\n\x0c", None).unwrap();
        assert_eq!(t.lines, ["── page 1 of 2 ──", "a[31mb", "── page 2 of 2 ──", "c"], "no escapes, no blank page ends");
        assert_eq!(t.pages, [0, 2]);
        assert_eq!(first_line(b"\n  \n oh \x07no \nmore"), Some("oh no".into()));
        assert_eq!(first_line(b" \n"), None);
    }

    #[test]
    fn search_ignores_case_and_keeps_bytes() {
        assert_eq!(find_all("Straße ÉTÉ été", "été"), [8..13, 14..19]);
        assert_eq!(find_all("aaaa", "aa"), [0..2, 2..4]);
        assert!(find_all("text", "").is_empty() && find_all("te", "text").is_empty());
    }

    #[test]
    fn slow_programs_are_stopped() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let err = crate::snapshot::wait(&mut child, "sleep", Duration::ZERO).unwrap_err();
        assert_eq!(err, "sleep took more than 0s");
        assert!(child.try_wait().unwrap().is_some_and(|s| !s.success()), "killed");
    }
}
