//! Tray icon of the daemon: a StatusNotifierItem on the session bus, shown by
//! any status bar with a tray (waybar, waymobar, KDE, GNOME with AppIndicator,
//! swaybar…). The icon tells whether there is unread mail, the tooltip lists
//! the newest messages, a click opens Orion and a middle click syncs.
//!
//! The icon is Orion's own: a filled envelope in the accent colour while
//! there is unread mail, grey otherwise. It is offered as SVG files (written
//! to the cache and found through `IconThemePath`) and, for bars that only
//! take pixels, as pixmaps drawn from the same shapes. Symbolic theme icons
//! (`mail-unread-symbolic`…) are black unless the bar recolours them, and many
//! do not: they are opt-in, `tray_icon = "theme"`.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::blocking::{connection, Connection};
use zbus::zvariant::OwnedObjectPath;

use crate::ipc::Status;

const ITEM_PATH: &str = "/StatusNotifierItem";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";

/// What the icon shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    pub unread: usize,
    pub error: bool,
    /// One entry per line of the tooltip.
    pub lines: Vec<String>,
}

impl View {
    pub fn of(status: &Status) -> View {
        let mut lines: Vec<String> = status.messages.iter().map(|m| format!("{} — {} · {}/{}", m.subject, m.from, m.account, m.mailbox)).collect();
        if status.unread > status.messages.len() && !status.messages.is_empty() {
            lines.push(format!("+{} more", status.unread - status.messages.len()));
        }
        let errors: Vec<String> = status.accounts.iter().filter_map(|a| a.error.as_ref().map(|e| format!("{}: {e}", a.name))).collect();
        let error = !errors.is_empty();
        lines.extend(errors);
        View { unread: status.unread, error, lines }
    }

    fn kind(&self) -> Kind {
        if self.error {
            Kind::Error
        } else if self.unread > 0 {
            Kind::Unread
        } else {
            Kind::Idle
        }
    }

    fn title(&self) -> String {
        match self.unread {
            0 => "Orion · no unread mail".into(),
            1 => "Orion · 1 unread message".into(),
            n => format!("Orion · {n} unread messages"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Idle,
    Unread,
    Error,
}

impl Kind {
    /// The icon in the icon theme (symbolic: the bar gives it its colour).
    fn theme_icon(self) -> &'static str {
        match self {
            Kind::Idle => "mail-read-symbolic",
            Kind::Unread => "mail-unread-symbolic",
            Kind::Error => "dialog-warning-symbolic",
        }
    }

    /// Orion's own icon, as written by [`write_icons`].
    fn own_icon(self) -> &'static str {
        match self {
            Kind::Idle => "orion-mail",
            Kind::Unread => "orion-mail-unread",
            Kind::Error => "orion-mail-error",
        }
    }
}

/// Which icon the item offers.
pub enum Icons {
    /// Orion's own, with this accent (RGB). `dir`: where its SVGs are, if
    /// they could be written; without it only the pixmaps are offered.
    Own { accent: [u8; 3], dir: Option<String> },
    /// The icon theme's symbolic mail icons.
    Theme,
}

impl Icons {
    /// Orion's icons with `accent`, their SVGs written under `cache`.
    pub fn own(accent: [u8; 3], cache: Option<&std::path::Path>) -> Icons {
        let dir = cache.and_then(|c| write_icons(&c.join("icons"), accent).ok());
        Icons::Own { accent, dir }
    }
}

/// Writes the three SVGs where a bar finds them by name: in `dir` itself and
/// as a hicolor theme inside it. Returns `dir` as `IconThemePath` wants it.
fn write_icons(dir: &std::path::Path, accent: [u8; 3]) -> std::io::Result<String> {
    let themed = dir.join("hicolor/scalable/status");
    std::fs::create_dir_all(&themed)?;
    for kind in [Kind::Idle, Kind::Unread, Kind::Error] {
        let svg = svg(kind, accent);
        let file = format!("{}.svg", kind.own_icon());
        std::fs::write(dir.join(&file), &svg)?;
        std::fs::write(themed.join(&file), &svg)?;
    }
    dir.to_str().map(str::to_string).ok_or_else(|| std::io::Error::other("the cache path is not UTF-8"))
}

type Pixmaps = Vec<(i32, i32, Vec<u8>)>;

/// What a click does.
pub struct Actions {
    /// Left click: open Orion.
    pub open: Box<dyn Fn() + Send + Sync>,
    /// Middle click: check for new mail now.
    pub sync: Box<dyn Fn() + Send + Sync>,
}

struct Item {
    view: Arc<Mutex<View>>,
    icons: Icons,
    actions: Actions,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &str {
        "Communications"
    }
    #[zbus(property)]
    fn id(&self) -> &str {
        "orion-mail"
    }
    #[zbus(property)]
    fn title(&self) -> &str {
        "Orion"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }
    #[zbus(property)]
    fn window_id(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> &str {
        match &self.icons {
            Icons::Own { dir: Some(dir), .. } => dir,
            _ => "",
        }
    }
    #[zbus(property)]
    fn icon_name(&self) -> String {
        let kind = self.view.lock().expect("tray view").kind();
        match &self.icons {
            Icons::Theme => kind.theme_icon().into(),
            Icons::Own { dir: Some(_), .. } => kind.own_icon().into(),
            Icons::Own { dir: None, .. } => String::new(),
        }
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Pixmaps {
        let kind = self.view.lock().expect("tray view").kind();
        let accent = match &self.icons {
            Icons::Own { accent, .. } => *accent,
            Icons::Theme => MAUVE,
        };
        [22, 32, 48, 64].into_iter().map(|size| (size as i32, size as i32, draw(kind, accent, size))).collect()
    }
    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn tool_tip(&self) -> (String, Pixmaps, String, String) {
        let view = self.view.lock().expect("tray view");
        (String::new(), Vec::new(), view.title(), view.lines.join("\n"))
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    /// No menu: the conventional path for "there is none".
    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from("/NO_DBUSMENU").expect("valid path")
    }

    fn activate(&self, _x: i32, _y: i32) {
        (self.actions.open)();
    }
    fn secondary_activate(&self, _x: i32, _y: i32) {
        (self.actions.sync)();
    }
    fn context_menu(&self, _x: i32, _y: i32) {
        (self.actions.sync)();
    }
    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

/// Handle of the running tray icon.
pub struct Tray {
    updates: Sender<View>,
}

impl Tray {
    pub fn update(&self, view: View) {
        let _ = self.updates.send(view);
    }
}

/// Puts the icon on the session bus. Fails when there is no session bus; a
/// missing tray is not an error (the icon appears when a bar with one starts).
pub fn start(actions: Actions, icons: Icons) -> zbus::Result<Tray> {
    let view = Arc::new(Mutex::new(View::default()));
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let conn = connection::Builder::session()?.name(name.as_str())?.serve_at(ITEM_PATH, Item { view: view.clone(), icons, actions })?.build()?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("tray".into()).spawn(move || serve(conn, name, view, rx)).map_err(|e| zbus::Error::Failure(e.to_string()))?;
    Ok(Tray { updates: tx })
}

fn serve(conn: Connection, name: String, view: Arc<Mutex<View>>, rx: Receiver<View>) {
    // The bar's tray (the "watcher") may start after us, or be restarted:
    // register again whenever its owner changes.
    let mut registered_with: Option<String> = None;
    loop {
        let owner = watcher_owner(&conn);
        if owner != registered_with {
            if owner.is_some() {
                let _ = conn.call_method(Some(WATCHER), WATCHER_PATH, Some(WATCHER), "RegisterStatusNotifierItem", &(name.as_str(),));
            }
            registered_with = owner;
        }
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(mut new) => {
                // Only the latest state matters.
                while let Ok(newer) = rx.try_recv() {
                    new = newer;
                }
                let mut current = view.lock().expect("tray view");
                if *current == new {
                    continue;
                }
                let icon_changed = current.kind() != new.kind();
                *current = new;
                drop(current);
                if icon_changed {
                    let _ = conn.emit_signal(None::<&str>, ITEM_PATH, ITEM_IFACE, "NewIcon", &());
                }
                let _ = conn.emit_signal(None::<&str>, ITEM_PATH, ITEM_IFACE, "NewToolTip", &());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn watcher_owner(conn: &Connection) -> Option<String> {
    let reply = conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetNameOwner", &(WATCHER,)).ok()?;
    reply.body().deserialize::<String>().ok()
}

// ------------------------------------------------------------------ the icon

/// The default accent (Catppuccin Mocha's mauve).
pub const MAUVE: [u8; 3] = [0xcb, 0xa6, 0xf7];

/// The icon, on a 64 × 64 canvas: a filled envelope (a rounded box and the
/// line of its flap) and, with unread mail or an error, a badge in the corner.
mod shape {
    pub const SIZE: f32 = 64.0;
    /// The box: left, top, right, bottom, corner radius.
    pub const BOX: (f32, f32, f32, f32, f32) = (5.0, 13.0, 59.0, 53.0, 8.0);
    /// The flap: a line from the top corners down to the middle.
    pub const FLAP: [(f32, f32); 3] = [(11.0, 20.0), (32.0, 37.0), (53.0, 20.0)];
    pub const FLAP_WIDTH: f32 = 4.5;
    /// The badge: centre and radius, and the clear ring around it.
    pub const BADGE: ((f32, f32), f32) = ((50.0, 15.0), 10.5);
    pub const BADGE_GAP: f32 = 3.5;
}

struct Colours {
    body: [u8; 3],
    flap: [u8; 3],
    badge: Option<[u8; 3]>,
}

/// Grey while there is nothing new; the accent, and a badge, with unread
/// mail; grey with a red badge when an account has an error.
fn colours(kind: Kind, accent: [u8; 3]) -> Colours {
    const GREY: [u8; 3] = [0xa6, 0xad, 0xc8];
    const DARK: [u8; 3] = [0x31, 0x32, 0x44];
    match kind {
        Kind::Idle => Colours { body: GREY, flap: DARK, badge: None },
        Kind::Unread => Colours { body: accent, flap: DARK, badge: Some([0xfa, 0xb3, 0x87]) },
        Kind::Error => Colours { body: GREY, flap: DARK, badge: Some([0xf3, 0x8b, 0xa8]) },
    }
}

/// The icon as SVG.
fn svg(kind: Kind, accent: [u8; 3]) -> String {
    use shape::*;
    let c = colours(kind, accent);
    let hex = |c: [u8; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    let (l, t, r, b, radius) = BOX;
    let [f0, f1, f2] = FLAP;
    let ((bx, by), br) = BADGE;
    let envelope = format!(
        r#"<rect x="{l}" y="{t}" width="{}" height="{}" rx="{radius}" fill="{}"/><path d="M{} {}L{} {}L{} {}" fill="none" stroke="{}" stroke-width="{FLAP_WIDTH}" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r - l,
        b - t,
        hex(c.body),
        f0.0,
        f0.1,
        f1.0,
        f1.1,
        f2.0,
        f2.1,
        hex(c.flap)
    );
    let body = match c.badge {
        None => envelope,
        // The envelope with a hole for the badge and the ring around it.
        Some(badge) => format!(
            r#"<mask id="m"><rect width="{SIZE}" height="{SIZE}" fill="white"/><circle cx="{bx}" cy="{by}" r="{}" fill="black"/></mask><g mask="url(#m)">{envelope}</g><circle cx="{bx}" cy="{by}" r="{br}" fill="{}"/>"#,
            br + BADGE_GAP,
            hex(badge)
        ),
    };
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{SIZE}" height="{SIZE}" viewBox="0 0 {SIZE} {SIZE}">{body}</svg>"#)
}

/// The same icon as pixels, `size` × `size`: ARGB32 in network byte order,
/// as the protocol wants it.
fn draw(kind: Kind, accent: [u8; 3], size: u32) -> Vec<u8> {
    use shape::*;
    let c = colours(kind, accent);
    let k = size as f32 / SIZE;
    let (l, t, r, b, radius) = BOX;
    let (centre, half) = (((l + r) / 2.0 * k, (t + b) / 2.0 * k), ((r - l) / 2.0 * k, (b - t) / 2.0 * k));
    let flap = FLAP.map(|(x, y)| (x * k, y * k));
    let ((bx, by), br) = BADGE;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            // The rounded box, then the flap line over it.
            let q = ((p.0 - centre.0).abs() - (half.0 - radius * k), (p.1 - centre.1).abs() - (half.1 - radius * k));
            let outside = (q.0.max(0.0).powi(2) + q.1.max(0.0).powi(2)).sqrt() + q.0.max(q.1).min(0.0) - radius * k;
            let mut alpha = (0.5 - outside).clamp(0.0, 1.0);
            let line = distance(p, flap[0], flap[1]).min(distance(p, flap[1], flap[2]));
            let on_line = (FLAP_WIDTH * k / 2.0 + 0.5 - line).clamp(0.0, 1.0);
            let mut rgb = [0, 1, 2].map(|i| c.body[i] as f32 * (1.0 - on_line) + c.flap[i] as f32 * on_line);
            if let Some(badge) = c.badge {
                let from_badge = ((p.0 - bx * k).powi(2) + (p.1 - by * k).powi(2)).sqrt();
                alpha *= (from_badge - (br + BADGE_GAP) * k + 0.5).clamp(0.0, 1.0);
                let a = (br * k + 0.5 - from_badge).clamp(0.0, 1.0);
                if a > 0.0 {
                    (rgb, alpha) = (badge.map(f32::from), a);
                }
            }
            out.push((alpha * 255.0) as u8);
            out.extend(rgb.map(|c| c as u8));
        }
    }
    out
}

/// Distance from `p` to the segment `a`–`b`.
fn distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * vx + (p.1 - a.1) * vy) / (vx * vx + vy * vy)).clamp(0.0, 1.0);
    ((p.0 - a.0 - t * vx).powi(2) + (p.1 - a.1 - t * vy).powi(2)).sqrt()
}

/// The command a click runs: the configured one, else Orion in a terminal.
pub fn open_command(configured: &str, env: &dyn Fn(&str) -> Option<String>, installed: &dyn Fn(&str) -> bool, orion: &str) -> Option<Vec<String>> {
    let words = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
    if !configured.trim().is_empty() {
        return Some(words(configured));
    }
    let with = |mut cmd: Vec<String>| {
        cmd.push(orion.to_string());
        Some(cmd)
    };
    if installed("xdg-terminal-exec") {
        return with(words("xdg-terminal-exec"));
    }
    if let Some(term) = env("TERMINAL").filter(|t| !t.trim().is_empty()) {
        return with(words(&format!("{term} -e")));
    }
    // Each with the way it takes a command to run.
    [("foot", ""), ("ghostty", "-e"), ("kitty", ""), ("alacritty", "-e"), ("wezterm", "start --"), ("konsole", "-e"), ("gnome-terminal", "--"), ("xterm", "-e")]
        .iter()
        .find(|(term, _)| installed(term))
        .and_then(|(term, flag)| with(words(&format!("{term} {flag}"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{AccountStatus, UnreadMessage};

    #[test]
    fn view_of_a_status() {
        let mut status = Status { unread: 3, ..Default::default() };
        status.messages.push(UnreadMessage { account: "work".into(), mailbox: "INBOX".into(), from: "Ana".into(), subject: "Hello".into(), ..Default::default() });
        let view = View::of(&status);
        assert_eq!(view.kind(), Kind::Unread);
        assert_eq!(view.title(), "Orion · 3 unread messages");
        assert_eq!(view.lines, ["Hello — Ana · work/INBOX", "+2 more"]);

        status.accounts.push(AccountStatus { name: "work".into(), error: Some("login failed".into()), ..Default::default() });
        let view = View::of(&status);
        assert_eq!(view.kind(), Kind::Error, "an error wins over unread");
        assert_eq!(view.lines.last().unwrap(), "work: login failed");

        let idle = View::of(&Status::default());
        assert_eq!((idle.kind(), idle.title().as_str()), (Kind::Idle, "Orion · no unread mail"));
        assert!(idle.lines.is_empty());
    }

    #[test]
    fn pixmaps() {
        for size in [22u32, 32, 48, 64] {
            let idle = draw(Kind::Idle, MAUVE, size);
            assert_eq!(idle.len(), (size * size * 4) as usize);
            let at = |img: &[u8], fx: f32, fy: f32| {
                let i = (((size as f32 * fy) as u32 * size + (size as f32 * fx) as u32) * 4) as usize;
                [img[i], img[i + 1], img[i + 2], img[i + 3]]
            };
            assert_eq!(at(&idle, 0.0, 0.0)[0], 0, "transparent corner");
            assert_eq!(at(&idle, 0.5, 0.7), [255, 0xa6, 0xad, 0xc8], "a filled, grey envelope");
            // Unread: the accent, and the badge where the idle icon has its corner.
            let unread = draw(Kind::Unread, [1, 2, 3], size);
            assert_eq!(at(&unread, 0.5, 0.7), [255, 1, 2, 3]);
            assert_eq!(at(&unread, 0.78, 0.23), [255, 0xfa, 0xb3, 0x87]);
            assert_eq!(at(&draw(Kind::Error, MAUVE, size), 0.78, 0.23), [255, 0xf3, 0x8b, 0xa8]);
        }
    }

    #[test]
    fn svg_icons_are_written_where_bars_look() {
        let dir = tempfile::Builder::new().prefix("orion-tray-").tempdir().unwrap();
        let Icons::Own { dir: Some(path), .. } = Icons::own([0x89, 0xb4, 0xfa], Some(dir.path())) else { panic!("icons not written") };
        assert_eq!(std::path::Path::new(&path), dir.path().join("icons"));
        for name in ["orion-mail", "orion-mail-unread", "orion-mail-error"] {
            let flat = std::fs::read_to_string(dir.path().join(format!("icons/{name}.svg"))).unwrap();
            assert_eq!(flat, std::fs::read_to_string(dir.path().join(format!("icons/hicolor/scalable/status/{name}.svg"))).unwrap());
            assert!(flat.starts_with("<svg xmlns") && flat.ends_with("</svg>"));
            assert_eq!(flat.contains("#89b4fa"), name == "orion-mail-unread", "{name}: the accent only with unread mail");
            assert_eq!(flat.contains("<mask"), name != "orion-mail", "{name}: a badge");
        }
        // Nowhere to write: pixmaps only.
        assert!(matches!(Icons::own(MAUVE, None), Icons::Own { dir: None, .. }));
    }

    #[test]
    fn what_a_click_runs() {
        let none = |_: &str| None;
        let only = |names: &'static [&'static str]| move |p: &str| names.contains(&p);
        let cmd = |c: Option<Vec<String>>| c.map(|c| c.join(" "));
        assert_eq!(cmd(open_command("kitty --class mail orion-mail", &none, &only(&["foot"]), "/usr/bin/orion-mail")).unwrap(), "kitty --class mail orion-mail", "the configured one, as is");
        assert_eq!(cmd(open_command("", &|_| Some("alacritty".into()), &only(&["xdg-terminal-exec", "foot"]), "orion-mail")).unwrap(), "xdg-terminal-exec orion-mail");
        assert_eq!(cmd(open_command("", &|_| Some("alacritty".into()), &only(&["foot"]), "orion-mail")).unwrap(), "alacritty -e orion-mail");
        assert_eq!(cmd(open_command("", &none, &only(&["xterm", "foot"]), "orion-mail")).unwrap(), "foot orion-mail");
        assert_eq!(cmd(open_command("", &none, &only(&["wezterm"]), "orion-mail")).unwrap(), "wezterm start -- orion-mail");
        assert_eq!(open_command("", &none, &only(&[]), "orion-mail"), None);
    }

    /// On a real session bus: the item answers like a StatusNotifierItem and
    /// clicks reach the actions. Skipped where there is no session bus.
    #[test]
    fn serves_a_status_notifier_item() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let Ok(client) = Connection::session() else {
            eprintln!("no session bus: test skipped");
            return;
        };
        let (opened, synced) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (o, s) = (opened.clone(), synced.clone());
        let tray = start(Actions { open: Box::new(move || { o.fetch_add(1, Ordering::SeqCst); }), sync: Box::new(move || { s.fetch_add(1, Ordering::SeqCst); }) }, Icons::Theme).unwrap();
        let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        let item = zbus::blocking::Proxy::new(&client, name.as_str(), ITEM_PATH, ITEM_IFACE).unwrap();
        assert_eq!(item.get_property::<String>("IconName").unwrap(), "mail-read-symbolic");
        assert_eq!(item.get_property::<String>("Status").unwrap(), "Active");

        tray.update(View { unread: 2, error: false, lines: vec!["Hello — Ana · work/INBOX".into()] });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        // Uncached: the properties change without PropertiesChanged (the protocol has its own signals).
        let fresh = zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(&client)
            .destination(name.as_str())
            .unwrap()
            .path(ITEM_PATH)
            .unwrap()
            .interface(ITEM_IFACE)
            .unwrap()
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .unwrap();
        while fresh.get_property::<String>("IconName").unwrap() != "mail-unread-symbolic" {
            assert!(std::time::Instant::now() < deadline, "the icon never changed");
            std::thread::sleep(Duration::from_millis(20));
        }
        let (_, _, title, text): (String, Pixmaps, String, String) = fresh.get_property("ToolTip").unwrap();
        assert_eq!((title.as_str(), text.as_str()), ("Orion · 2 unread messages", "Hello — Ana · work/INBOX"));
        let pixmaps: Pixmaps = fresh.get_property("IconPixmap").unwrap();
        assert_eq!(pixmaps.iter().map(|p| p.0).collect::<Vec<_>>(), [22, 32, 48, 64]);

        // With a tray running (a bar), the item is registered in it.
        if watcher_owner(&client).is_some() {
            let watcher = zbus::blocking::Proxy::new(&client, WATCHER, WATCHER_PATH, WATCHER).unwrap();
            let items: Vec<String> = watcher.get_property("RegisteredStatusNotifierItems").unwrap();
            assert!(items.iter().any(|i| i.starts_with(&name)), "registered: {items:?}");
        }

        fresh.call::<_, _, ()>("Activate", &(0i32, 0i32)).unwrap();
        fresh.call::<_, _, ()>("SecondaryActivate", &(0i32, 0i32)).unwrap();
        assert_eq!((opened.load(Ordering::SeqCst), synced.load(Ordering::SeqCst)), (1, 1));
    }

    /// Diagnostic: `ORION_TRAY_PNG=dir cargo test -p orion-tui tray_png -- --ignored` writes the drawn icons.
    #[test]
    #[ignore]
    fn tray_png() {
        let Ok(dir) = std::env::var("ORION_TRAY_PNG") else { return };
        for (kind, name) in [(Kind::Idle, "idle"), (Kind::Unread, "unread"), (Kind::Error, "error")] {
            std::fs::write(format!("{dir}/{name}.svg"), svg(kind, MAUVE)).unwrap();
            for size in [22, 96] {
                let argb = draw(kind, MAUVE, size);
                let rgba: Vec<u8> = argb.chunks(4).flat_map(|p| [p[1], p[2], p[3], p[0]]).collect();
                image::RgbaImage::from_raw(size, size, rgba).unwrap().save(format!("{dir}/{name}-{size}.png")).unwrap();
            }
        }
    }
}
