//! "Original" view: the message's HTML drawn by a real browser engine
//! (headless Chromium) into an image, shown with sixel/kitty. Terminals
//! without images get the text of the page as text, at the place the browser
//! gives it, over an image of the rest.
//!
//! Locked down: `<script>` is removed and a Content-Security-Policy forbids
//! scripts and every network load (only `data:` images, inline styles and
//! fonts). Embedded (`cid:`) images and remote images the user already
//! loaded with `L` are inlined as `data:` URIs; nothing else is fetched.
//! Chromium also runs with a dead proxy and a throwaway profile.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use base64::{prelude::BASE64_STANDARD, Engine};
use orion_core::model::Attachment;
use ratatui::style::{Color, Modifier, Style};
use ratatui_image::FontSize;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::mosaic::TextRun;

/// CSS pixels of the viewport height: longer messages are cut there.
const VIEWPORT_HEIGHT: u32 = 6000;
const TIMEOUT: Duration = Duration::from_secs(40);

const CSP: &str = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline' data:; font-src data:">"#;

/// Lays out and returns the text of the page (see the file).
const MEASURE: &str = include_str!("measure.js");
/// CSS pixels per column that leave a newsletter (600 px) some 80 columns.
const COLUMN: f32 = 7.5;
/// Pixels per column of the image under the text: as many as are looked at.
const POINTS: f32 = 8.0;

pub struct Snapshot {
    pub png: Vec<u8>,
    /// The room it takes, in pixels of the terminal.
    pub size: (u32, u32),
    /// The columns it was made for.
    pub cols: u16,
    /// Text missing from the image, to be written over it.
    pub text: Vec<TextRun>,
}

/// The browser to use: the configured one, else the first Chromium found.
pub fn find_browser(configured: Option<&str>) -> Option<String> {
    let candidates: Vec<&str> = match configured {
        Some(c) => vec![c],
        None => vec!["chromium", "chromium-browser", "google-chrome-stable", "google-chrome"],
    };
    candidates.into_iter().find(|c| which(c)).map(str::to_string)
}

fn which(cmd: &str) -> bool {
    if cmd.contains('/') {
        return Path::new(cmd).is_file();
    }
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

/// The HTML as Chromium gets it: no scripts, the CSP first in `<head>`, and
/// the images we have (embedded or already downloaded) inlined.
#[cfg(test)]
pub fn prepare(html: &str, attachments: &[Attachment]) -> String {
    prepare_with(html, attachments, false)
}

/// Like `prepare`; `numbers` adds each link's number (as `o` uses it) as a
/// small badge, drawn by the browser where the link is.
pub fn prepare_with(html: &str, attachments: &[Attachment], numbers: bool) -> String {
    let html = if numbers { orion_html::number_links(html, &badge_style()) } else { html.to_string() };
    let mut out = strip_scripts(&html);
    for a in attachments.iter().filter(|a| a.is_image()) {
        let data = format!("data:{};base64,{}", a.mime, BASE64_STANDARD.encode(&a.data));
        let mut targets = Vec::new();
        if let Some(cid) = &a.content_id {
            targets.push(format!("cid:{cid}"));
        }
        if a.name.starts_with("http://") || a.name.starts_with("https://") {
            targets.push(a.name.clone());
            targets.push(a.name.replace('&', "&amp;"));
        }
        for t in targets {
            out = out.replace(&format!("\"{t}\""), &format!("\"{data}\"")).replace(&format!("'{t}'"), &format!("'{data}'"));
        }
    }
    insert_csp(&out)
}

/// The link-number badge: the theme's accent, small, raised like a footnote.
fn badge_style() -> String {
    let hex = |c: ratatui::style::Color| match c {
        ratatui::style::Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        _ => "#cba6f7".into(),
    };
    let t = crate::theme::theme();
    format!(
        "display:inline-block;margin:0 0 0 3px;padding:0 5px;border-radius:7px;background:{};color:#1e1e2e;\
         font:bold 11px/15px sans-serif;letter-spacing:0;text-decoration:none;text-transform:none;vertical-align:super;\
         box-shadow:0 0 0 1px #1e1e2e",
        hex(t.accent)
    )
}

fn strip_scripts(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    while let Some(start) = lower[i..].find("<script").map(|p| p + i) {
        out.push_str(&html[i..start]);
        i = match lower[start..].find("</script").map(|p| p + start) {
            Some(end) => lower[end..].find('>').map(|p| p + end + 1).unwrap_or(html.len()),
            None => html.len(),
        };
    }
    out.push_str(&html[i..]);
    out
}

/// The CSP must come before anything that loads: right after `<head …>`, or
/// in a `<head>` of its own after `<html …>`, or at the very start.
fn insert_csp(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let after = |tag: &str| lower.find(tag).and_then(|p| lower[p..].find('>').map(|q| p + q + 1));
    match after("<head") {
        Some(p) => format!("{}{CSP}{}", &html[..p], &html[p..]),
        None => match after("<html") {
            Some(p) => format!("{}<head>{CSP}</head>{}", &html[..p], &html[p..]),
            None => format!("<head>{CSP}</head>{html}"),
        },
    }
}

/// Renders the page `cols` cells wide. Newsletters are designed for ~600–800
/// CSS px, so the viewport stays there and the scale factor makes up the
/// difference (sharp text, not a tiny page in a sea of white). With `text`
/// the text comes apart from the image.
pub fn render(browser: &str, html: &str, cols: u16, cell: FontSize, text: bool) -> Result<Snapshot, String> {
    let width = cols as u32 * cell.width as u32;
    // Beyond 3× the page gets wider instead (very wide panes).
    let css = if text { ((cols as f32 * COLUMN).ceil() as u32).max(480) } else { width.clamp(480, 900).max(width.div_ceil(3)) };
    let scale = |css: u32| if text { POINTS * cols as f32 / css as f32 } else { (width as f32 / css as f32).max(1.0) };
    let dir = tempfile::Builder::new().prefix("orion-render-").tempdir().map_err(|e| e.to_string())?;
    let page = dir.path().join("message.html");
    std::fs::write(&page, html).map_err(|e| e.to_string())?;

    let mut b = Browser::start(browser, dir.path())?;
    b.resize(css, scale(css))?;
    b.open(&format!("file://{}", page.display()))?;
    // Mails of a fixed width that does not fit: smaller rather than cut.
    let needs = b.evaluate("document.documentElement.scrollWidth")?.as_u64().ok_or("the page has no width")? as u32;
    let css = needs.clamp(css, 2 * css);
    b.resize(css, scale(css))?;
    let cell_css = css as f32 / cols as f32;
    let row_css = cell_css * cell.height as f32 / cell.width as f32;
    let runs: Vec<Run> = if text {
        serde_json::from_value(b.evaluate(&format!("({MEASURE})({cell_css}, {row_css})"))?).map_err(|e| format!("the text of the page: {e}"))?
    } else {
        Vec::new()
    };
    let png = b.screenshot()?;
    b.close()?;

    let img = image::load_from_memory(&png).map_err(|e| format!("the screenshot: {e}"))?.to_rgb8();
    let mut keep = filled_height(&img);
    let mut size = (img.width(), keep);
    if text {
        // Whole rows, down to the last one with something in it.
        let row = row_css * scale(css);
        let last = runs.iter().map(|r| r.row as u32 + 1).max().unwrap_or(0);
        let rows = (keep as f32 / row).ceil().max(last as f32);
        keep = ((rows * row).round() as u32).min(img.height());
        size = (width, rows as u32 * cell.height as u32);
    }
    let img = image::imageops::crop_imm(&img, 0, 0, img.width(), keep).to_image();
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(Snapshot { png, size, cols, text: runs.into_iter().map(TextRun::from).collect() })
}

/// Text of the page as `measure.js` returns it.
#[derive(Deserialize)]
struct Run {
    row: u16,
    col: u16,
    text: String,
    color: [u8; 3],
    /// The background, where it is not the picture's.
    back: Option<[u8; 3]>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl From<Run> for TextRun {
    fn from(r: Run) -> Self {
        let rgb = |[red, green, blue]: [u8; 3]| Color::Rgb(red, green, blue);
        let plain = Style { fg: Some(rgb(r.color)), bg: r.back.map(rgb), ..Style::new() };
        let modifiers = [(r.bold, Modifier::BOLD), (r.italic, Modifier::ITALIC), (r.underline, Modifier::UNDERLINED), (r.strike, Modifier::CROSSED_OUT)];
        let style = modifiers.iter().filter(|(on, _)| *on).fold(plain, |s, (_, m)| s.add_modifier(*m));
        TextRun { row: r.row, col: r.col, text: r.text, style }
    }
}

/// A headless browser with one page, driven over its DevTools pipe.
struct Browser {
    name: String,
    child: Child,
    commands: ChildStdin,
    messages: Receiver<Result<Value, String>>,
    /// What it says on stderr.
    log: PathBuf,
    deadline: Instant,
    last_id: u64,
    session: Option<String>,
    loaded: bool,
}

impl Browser {
    /// Keeps its files in `dir`.
    fn start(name: &str, dir: &Path) -> Result<Browser, String> {
        let log = dir.join("browser.log");
        let stderr = File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
        // The browser reads commands from descriptor 3 and answers on 4.
        let mut child = Command::new("sh")
            .args(["-c", r#"exec "$@" 3<&0 4>&1 </dev/null >/dev/null"#, "sh", name])
            .args([
                "--headless=new",
                "--remote-debugging-pipe",
                "--disable-gpu",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-extensions",
                "--disable-sync",
                "--disable-background-networking",
                "--disable-component-update",
                "--hide-scrollbars",
                // No network even if something slipped past the CSP.
                "--proxy-server=127.0.0.1:9",
                "--proxy-bypass-list=<-loopback>",
            ])
            .arg(format!("--user-data-dir={}", dir.join("profile").display()))
            .arg("about:blank")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .map_err(|e| format!("{name}: {e}"))?;
        let commands = child.stdin.take().expect("piped");
        let answers = BufReader::new(child.stdout.take().expect("piped"));
        let (tx, messages) = mpsc::channel();
        std::thread::spawn(move || {
            for m in answers.split(0) {
                let m = m.map_err(|e| e.to_string()).and_then(|m| serde_json::from_slice(&m).map_err(|e| e.to_string()));
                if tx.send(m).is_err() {
                    return; // the page is done
                }
            }
        });
        let deadline = Instant::now() + TIMEOUT;
        let mut b = Browser { name: name.into(), child, commands, messages, log, deadline, last_id: 0, session: None, loaded: false };
        let target = b.call("Target.createTarget", json!({ "url": "about:blank" }))?;
        let session = b.call("Target.attachToTarget", json!({ "targetId": target["targetId"], "flatten": true }))?;
        b.session = Some(session["sessionId"].as_str().ok_or_else(|| format!("{name} opened no page"))?.into());
        Ok(b)
    }

    /// Sends a command and waits for its answer.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.last_id += 1;
        let mut command = json!({ "id": self.last_id, "method": method, "params": params });
        if let Some(s) = &self.session {
            command["sessionId"] = json!(s);
        }
        if let Err(e) = self.commands.write_all(format!("{command}\0").as_bytes()) {
            return Err(self.ended(&e.to_string()));
        }
        loop {
            let mut m = self.next()?;
            if m["id"] == self.last_id {
                return match m.get("error") {
                    Some(e) => Err(format!("{}: {method}: {}", self.name, e["message"])),
                    None => Ok(m["result"].take()),
                };
            }
        }
    }

    fn next(&mut self) -> Result<Value, String> {
        let m = match self.messages.recv_timeout(self.deadline.saturating_duration_since(Instant::now())) {
            Ok(m) => m.map_err(|e| format!("{}: {e}", self.name))?,
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(format!("{} took more than {}s", self.name, TIMEOUT.as_secs())),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(self.ended("it closed")),
        };
        self.loaded |= m["method"] == "Page.loadEventFired";
        Ok(m)
    }

    /// Why the browser is gone: the last thing it said, else `error`.
    fn ended(&mut self, error: &str) -> String {
        let ended = wait(&mut self.child, &self.name, Duration::from_secs(2));
        let log = match ended.and_then(|_| std::fs::read(&self.log).map_err(|e| format!("its log: {e}"))) {
            Ok(l) => String::from_utf8_lossy(&l).into_owned(),
            Err(e) => return format!("{} failed: {error}; {e}", self.name),
        };
        let last = log.lines().rfind(|l| !l.contains("dbus") && !l.trim().is_empty());
        format!("{} failed: {}", self.name, last.unwrap_or(error))
    }

    fn resize(&mut self, width: u32, scale: f32) -> Result<(), String> {
        let size = json!({ "width": width, "height": VIEWPORT_HEIGHT, "deviceScaleFactor": scale, "mobile": false });
        self.call("Emulation.setDeviceMetricsOverride", size).map(drop)
    }

    fn open(&mut self, url: &str) -> Result<(), String> {
        self.call("Page.enable", json!({}))?;
        let page = self.call("Page.navigate", json!({ "url": url }))?;
        if let Some(e) = page["errorText"].as_str() {
            return Err(format!("{}: {e}", self.name));
        }
        while !self.loaded {
            self.next()?;
        }
        Ok(())
    }

    fn evaluate(&mut self, script: &str) -> Result<Value, String> {
        let mut r = self.call("Runtime.evaluate", json!({ "expression": script, "returnByValue": true }))?;
        match r.get("exceptionDetails") {
            Some(e) => Err(format!("{}: {}", self.name, e["exception"]["description"])),
            None => Ok(r["result"]["value"].take()),
        }
    }

    fn screenshot(&mut self) -> Result<Vec<u8>, String> {
        let shot = self.call("Page.captureScreenshot", json!({ "format": "png", "optimizeForSpeed": true }))?;
        let data = shot["data"].as_str().ok_or_else(|| format!("{} took no screenshot", self.name))?;
        BASE64_STANDARD.decode(data).map_err(|e| format!("the screenshot: {e}"))
    }

    fn close(mut self) -> Result<(), String> {
        self.session = None;
        self.call("Browser.close", json!({}))?;
        wait(&mut self.child, &self.name, TIMEOUT).map(drop)
    }
}

impl Drop for Browser {
    /// After an error it is still running; else this does nothing.
    fn drop(&mut self) {
        if let Err(e) = self.child.kill().and_then(|_| self.child.wait()) {
            eprintln!("could not stop {}: {e}", self.name);
        }
    }
}

/// Waits for a program to end; kills it if it takes longer than `timeout`.
pub fn wait(child: &mut Child, name: &str, timeout: Duration) -> Result<ExitStatus, String> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if start.elapsed() > timeout => {
                child.kill().and_then(|_| child.wait()).map_err(|e| format!("could not stop {name}: {e}"))?;
                return Err(format!("{name} took more than {}s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("{name}: {e}")),
        }
    }
}

/// The viewport is taller than most messages: the height without the empty
/// rows at the bottom (the color of the last row), but for a small margin.
fn filled_height(img: &image::RgbImage) -> u32 {
    let (w, h) = img.dimensions();
    let bg = *img.get_pixel(w / 2, h - 1);
    let last = (1..h).rfind(|&y| (0..w).any(|x| *img.get_pixel(x, y) != bg)).unwrap_or(0);
    (last + 24).min(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: FontSize = FontSize::new(10, 20);

    fn att(name: &str, cid: Option<&str>) -> Attachment {
        Attachment { name: name.into(), mime: "image/png".into(), inline: true, content_id: cid.map(Into::into), data: vec![1, 2, 3] }
    }

    #[test]
    fn locks_down_the_html() {
        let html = r#"<html><HEAD><title>x</title></head><body><SCRIPT>alert(1)</script><p>hi</p><script src="x.js"></script>
            <img src="cid:logo@x"><img src='https://cdn.example.com/a.png?x=1&amp;y=2'><img src="https://track.example.com/p.gif"></body></html>"#;
        let atts = [att("logo.png", Some("logo@x")), att("https://cdn.example.com/a.png?x=1&y=2", None)];
        let out = prepare(html, &atts);
        assert!(!out.to_ascii_lowercase().contains("<script"), "{out}");
        assert!(out.contains("<p>hi</p>"));
        assert!(out.find("Content-Security-Policy").unwrap() < out.find("<title>").unwrap(), "CSP first in head");
        assert_eq!(out.matches("data:image/png;base64,AQID").count(), 2, "cid and loaded remote image inlined");
        assert!(out.contains("https://track.example.com/p.gif"), "not loaded: left for the CSP to block");
        // Without <head> or <html>.
        assert!(prepare("<p>x</p>", &[]).starts_with("<head><meta http-equiv=\"Content-Security-Policy\""));
        assert!(prepare("<html lang=en><body>x", &[]).starts_with("<html lang=en><head><meta"));
    }

    #[test]
    fn link_numbers_match_the_text_view() {
        // Hidden links and other schemes are not numbered, as in the text view.
        let html = r#"<html><body><a href="https://one.example">One</a> <div style="display:none"><a href="https://hidden.example">x</a></div>
            <a href="javascript:alert(1)">bad</a> <a href="mailto:ana@example.org">Two</a> <a href="https://three.example"><img src="cid:x"></a></body></html>"#;
        let doc = orion_html::Doc::parse(html);
        assert_eq!(doc.links, ["https://one.example", "mailto:ana@example.org", "https://three.example"]);
        let out = prepare_with(html, &[], true);
        let badge = |n: usize| format!(">{n}</span></a>");
        assert!(out.contains("One<span style=") && out.contains(&badge(1)), "{out}");
        assert!(out.contains("Two<span") && out.contains(&badge(2)));
        assert!(out.contains(&badge(3)));
        assert!(!out.contains(">4</span>"), "only the three counted links");
        assert!(out.contains("Content-Security-Policy"), "still locked down");
        assert!(!prepare_with(html, &[], false).contains("<span style"), "off when link markers are off");
    }

    #[test]
    fn trims_empty_bottom() {
        let mut img = image::RgbImage::from_pixel(10, 1000, image::Rgb([255, 255, 255]));
        img.put_pixel(3, 100, image::Rgb([0, 0, 0]));
        assert_eq!(filled_height(&img), 124);
    }

    #[test]
    fn renders_with_chromium_offline() {
        let Some(browser) = find_browser(None) else {
            eprintln!("chromium not installed: test skipped");
            return;
        };
        // A local server that must never be contacted.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let html = format!(
            r#"<html><body style="margin:0;background:#fff"><div style="background:#76b900;height:300px">x</div>
               <img src="http://127.0.0.1:{port}/leak.png"><script>document.body.style.background='red'</script></body></html>"#
        );
        let snap = render(&browser, &prepare(&html, &[]), 80, CELL, false).unwrap();
        assert_eq!(snap.size.0, 800);
        // A very wide pane (ghostty, 150 columns × 21 px) is filled too.
        let wide = render(&browser, &prepare(&html, &[]), 150, FontSize::new(21, 46), false).unwrap();
        assert!((3140..=3160).contains(&wide.size.0), "{:?}", wide.size);
        assert!(snap.size.1 >= 300 && snap.size.1 < 1000, "trimmed: {:?}", snap.size);
        let img = image::load_from_memory(&snap.png).unwrap().to_rgb8();
        assert_eq!(*img.get_pixel(10, 10), image::Rgb([0x76, 0xb9, 0x00]), "drawn by the engine");
        assert!(listener.accept().is_err(), "nothing may reach the network");
    }

    /// The page's text and what is left in its picture, 80 columns wide.
    fn text_of(body: &str) -> Option<(Vec<TextRun>, image::RgbImage)> {
        let Some(browser) = find_browser(None) else {
            eprintln!("chromium not installed: test skipped");
            return None;
        };
        let html = format!("<html><body style='margin:0;font:16px serif'>{body}</body></html>");
        let snap = render(&browser, &prepare(&html, &[]), 80, CELL, true).unwrap();
        assert_eq!((snap.cols, snap.size.0, snap.size.1 % CELL.height as u32), (80, 800, 0), "whole cells");
        Some((snap.text, image::load_from_memory(&snap.png).unwrap().to_rgb8()))
    }

    fn places(text: &[TextRun]) -> Vec<(u16, u16, &str)> {
        text.iter().map(|r| (r.row, r.col, r.text.trim_end())).collect()
    }

    #[test]
    fn text_comes_apart_from_the_picture() {
        let Some((text, picture)) = text_of(
            "<div>Big <b style='font-size:40px;color:#c00000'>news</b> <a href='https://a.example' style='color:#0000c0'>here</a></div>\
             <div style='text-align:center;text-transform:uppercase'>middle</div>",
        ) else { return };
        assert_eq!(places(&text), [(0, 0, "Big"), (0, 4, "news"), (0, 9, "here"), (1, 37, "MIDDLE")]);
        assert_eq!(text[1].style, Style::new().fg(Color::Rgb(192, 0, 0)).add_modifier(Modifier::BOLD));
        assert_eq!(text[2].style, Style::new().fg(Color::Rgb(0, 0, 192)).add_modifier(Modifier::UNDERLINED));
        assert!(picture.pixels().all(|p| p.0 == [255; 3]), "no glyphs left behind the text");
    }

    #[test]
    fn hidden_text_stays_hidden() {
        let Some((text, _)) = text_of(
            "<div style='max-height:0;overflow:hidden'>preheader</div><div style='opacity:0'>clear</div><div style='font-size:1px'>tiny</div>\
             <div style='color:transparent'>glass</div><div>shown</div>",
        ) else { return };
        assert_eq!(text.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["shown"]);
    }

    #[test]
    fn text_the_page_has_no_node_for() {
        let Some((text, picture)) = text_of(
            "<ol start=3 style='margin:0'><li>three<li>four</ol><ul style='margin:0'><li>dot</ul>\
             <img src='https://a.example/x.png' alt='A photo'><img src='https://a.example/y.png' width=90 height=90>",
        ) else { return };
        let words: Vec<_> = text.iter().map(|r| r.text.trim()).collect();
        assert_eq!(words, ["3.", "three", "4.", "four", "•", "dot", "A photo"]);
        assert_eq!(text[0].col + 3, text[1].col, "the marker hangs before its item");
        assert!(picture.pixels().all(|p| p.0 == [255; 3]), "no icons for missing images");
    }

    #[test]
    fn small_labels_are_cells_and_buttons_are_picture() {
        let Some((text, picture)) = text_of(
            "<div>Link<span style='display:inline-block;margin-left:3px;padding:0 5px;background:#cba6f7;font:bold 11px/15px serif;vertical-align:super'>7</span></div>\
             <a style='display:inline-block;background:#0000c0;color:#fff;padding:20px'>Buy</a>",
        ) else { return };
        assert_eq!((text[1].row, text[1].col, text[1].text.as_str(), text[1].style.bg), (0, 4, " 7 ", Some(Color::Rgb(0xcb, 0xa6, 0xf7))));
        assert_eq!((text[2].text.as_str(), text[2].style.bg), ("Buy", None));
        assert!(picture.pixels().any(|p| p.0 == [0, 0, 192]) && picture.pixels().all(|p| p.0 != [0xcb, 0xa6, 0xf7]));
    }

    #[test]
    fn wide_mails_shrink_to_fit() {
        let Some((text, _)) = text_of("<table width=900 cellspacing=0 cellpadding=0><tr><td>left<td align=right>right</table>") else { return };
        assert_eq!(places(&text), [(0, 0, "left"), (0, 75, "right")]);
    }

    #[test]
    fn a_browser_that_fails_says_why() {
        let error = |browser: &str| render(browser, "x", 80, CELL, true).err().unwrap();
        assert!(error("/nonexistent/chrome").contains("/nonexistent/chrome"), "{}", error("/nonexistent/chrome"));
        assert!(error("false").contains("false failed"), "{}", error("false"));
        // What it said last, or why that is not known.
        let dir = tempfile::tempdir().unwrap();
        let script = |name: &str, does: &str| {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{does}\nexit 1\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            error(path.to_str().unwrap())
        };
        let said = script("says", "echo first >&2; echo no display >&2");
        assert!(said.ends_with("says failed: no display"), "{said}");
        let lost = script("loses", r#"for a; do case $a in --user-data-dir=*) rm "$(dirname "${a#*=}")/browser.log";; esac; done"#);
        assert!(lost.contains("loses failed: ") && lost.contains("its log: No such file"), "{lost}");
    }
}

/// Diagnostic: `ORION_SNAPSHOT_EML=msg.eml ORION_SNAPSHOT_OUT=out.png cargo test -p orion-tui snapshot_file -- --ignored`
#[cfg(test)]
#[test]
#[ignore]
fn snapshot_file() {
    let (Ok(eml), Ok(out)) = (std::env::var("ORION_SNAPSHOT_EML"), std::env::var("ORION_SNAPSHOT_OUT")) else { return };
    let raw = std::fs::read(eml).unwrap();
    let view = orion_core::parse::message_view(&raw).unwrap();
    let html = view.html.clone().expect("html part");
    let width: u32 = std::env::var("ORION_SNAPSHOT_WIDTH").ok().and_then(|w| w.parse().ok()).unwrap_or(1200);
    let snap = render(&find_browser(None).expect("chromium"), &prepare_with(&html, &view.attachments, true), (width / 10) as u16, FontSize::new(10, 20), false).unwrap();
    eprintln!("size {:?}", snap.size);
    std::fs::write(out, snap.png).unwrap();
}
