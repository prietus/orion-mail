//! Tray icon of the daemon: a StatusNotifierItem on the session bus, shown by
//! any status bar with a tray (waybar, waymobar, KDE, GNOME with AppIndicator,
//! swaybar…). The icon tells whether there is unread mail, the tooltip lists
//! the newest messages, a click opens Orion and a middle click syncs.
//!
//! The icon is Orion's own drawing (a pixmap) by default. Symbolic theme
//! icons (`mail-unread-symbolic`…) are black unless the bar recolours them,
//! and many do not (black on a dark bar): they are opt-in, `tray_icon = "theme"`.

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
    fn icon_name(self) -> &'static str {
        match self {
            Kind::Idle => "mail-read-symbolic",
            Kind::Unread => "mail-unread-symbolic",
            Kind::Error => "dialog-warning-symbolic",
        }
    }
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
    /// Offer the theme's icon names too (bars prefer them to the pixmap).
    themed: bool,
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
        ""
    }
    #[zbus(property)]
    fn icon_name(&self) -> String {
        if !self.themed {
            return String::new();
        }
        self.view.lock().expect("tray view").kind().icon_name().into()
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Pixmaps {
        let kind = self.view.lock().expect("tray view").kind();
        [22, 32, 48].into_iter().map(|size| (size as i32, size as i32, draw(kind, size))).collect()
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
pub fn start(actions: Actions, themed: bool) -> zbus::Result<Tray> {
    let view = Arc::new(Mutex::new(View::default()));
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let conn = connection::Builder::session()?.name(name.as_str())?.serve_at(ITEM_PATH, Item { view: view.clone(), themed, actions })?.build()?;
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

// ---------------------------------------------------------------- the pixmap

/// The fallback icon: an envelope, with a dot when there is unread mail (red
/// when an account has an error). ARGB32 in network byte order, as the
/// protocol wants it.
fn draw(kind: Kind, size: u32) -> Vec<u8> {
    // A light grey that reads on dark bars and, being mid-tone, on light ones.
    const INK: [f32; 3] = [0.78, 0.80, 0.86];
    let dot = match kind {
        Kind::Idle => None,
        Kind::Unread => Some([0.98, 0.70, 0.53]),
        Kind::Error => Some([0.95, 0.55, 0.66]),
    };
    let s = size as f32;
    let stroke = (s / 14.0).max(1.2);
    // The envelope: a box and its flap, in units of the icon size.
    let (l, r, t, b) = (0.10 * s, 0.90 * s, 0.24 * s, 0.78 * s);
    let mid = ((l + r) / 2.0, 0.56 * s);
    let segments = [((l, t), (r, t)), ((r, t), (r, b)), ((r, b), (l, b)), ((l, b), (l, t)), ((l, t), mid), (mid, (r, t))];
    let (dot_c, dot_r) = ((0.78 * s, 0.26 * s), 0.20 * s);
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let d = segments.iter().map(|&(a, b)| distance(p, a, b)).fold(f32::MAX, f32::min);
            let mut alpha = (stroke / 2.0 + 0.5 - d).clamp(0.0, 1.0);
            let mut rgb = INK;
            if let Some(color) = dot {
                let dd = ((p.0 - dot_c.0).powi(2) + (p.1 - dot_c.1).powi(2)).sqrt();
                // A gap around the dot, so it stands out from the envelope.
                alpha *= (dd - dot_r - stroke * 0.5).clamp(0.0, 1.0);
                let a = (dot_r + 0.5 - dd).clamp(0.0, 1.0);
                if a > 0.0 {
                    (rgb, alpha) = (color, a);
                }
            }
            out.push((alpha * 255.0) as u8);
            out.extend(rgb.map(|c| (c * 255.0) as u8));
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
        for size in [22u32, 32, 48] {
            let idle = draw(Kind::Idle, size);
            assert_eq!(idle.len(), (size * size * 4) as usize);
            let alpha = |img: &[u8], x: u32, y: u32| img[((y * size + x) * 4) as usize];
            assert_eq!(alpha(&idle, 0, 0), 0, "transparent corner");
            assert!(alpha(&idle, size / 2, (size as f32 * 0.24) as u32) > 128, "the top edge of the envelope is drawn");
            // The unread dot: opaque and coloured where the idle icon is empty.
            let unread = draw(Kind::Unread, size);
            let (x, y) = ((size as f32 * 0.78) as u32, (size as f32 * 0.14) as u32);
            assert_eq!(alpha(&idle, x, y), 0);
            assert_eq!(alpha(&unread, x, y), 255);
            assert_ne!(draw(Kind::Error, size), unread);
        }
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
        let tray = start(Actions { open: Box::new(move || { o.fetch_add(1, Ordering::SeqCst); }), sync: Box::new(move || { s.fetch_add(1, Ordering::SeqCst); }) }, true).unwrap();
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
        assert_eq!(pixmaps.iter().map(|p| p.0).collect::<Vec<_>>(), [22, 32, 48]);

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
            let size = 96;
            let argb = draw(kind, size);
            let rgba: Vec<u8> = argb.chunks(4).flat_map(|p| [p[1], p[2], p[3], p[0]]).collect();
            image::RgbaImage::from_raw(size, size, rgba).unwrap().save(format!("{dir}/{name}.png")).unwrap();
        }
    }
}
