//! `orion-mail native-host`: the bridge between the daemon and the browser
//! extension (`contrib/browser`), which offers a verification code at the
//! field that asks for it.
//!
//! An extension cannot open a Unix socket. The browser starts this process
//! instead ("native messaging") and talks to it over stdin/stdout: every
//! message is a 32-bit length in native byte order, then that many bytes of
//! JSON. We subscribe to the daemon and pass on the `code` events, nothing
//! else of the mail. The browser closes our stdin when it is done with us.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::client::Client;
use crate::ipc::{Command, DaemonEvent};

/// Name of the native messaging host: the extension asks for it, and the
/// manifest file is `<name>.json`.
pub const HOST_NAME: &str = "orion_mail";
/// The only extension allowed to start the host.
pub const EXTENSION_ID: &str = "codes@orion-mail";

/// Firefox starts a host as `<binary> <path of its manifest> <extension id>`:
/// the manifest can name a binary but no arguments, so this is how
/// `orion-mail` knows that it is wanted as the host.
pub fn is_browser_invocation(args: &[String]) -> bool {
    matches!(args, [manifest, id] if id == EXTENSION_ID && manifest.ends_with(&format!("{HOST_NAME}.json")))
}

/// Runs until the browser goes away. The daemon may come and go.
pub fn run(socket: &Path) -> Result<()> {
    std::thread::spawn(|| {
        let mut stdin = io::stdin().lock();
        let mut sink = [0u8; 4096];
        // Nothing the extension says matters: only that it stops being there.
        while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
        std::process::exit(0);
    });
    let mut out = io::stdout().lock();
    let mut connected = None;
    loop {
        let error = match session(socket, &mut out, &mut connected) {
            // A broken pipe to the browser: it is gone.
            Err(e) if e.downcast_ref::<Gone>().is_some() => return Ok(()),
            Err(e) => format!("{e:#}"),
            Ok(()) => "the daemon closed the connection".to_string(),
        };
        // Say it once, not every few seconds while the daemon is down.
        if connected != Some(false) {
            connected = Some(false);
            if write_message(&mut out, &json!({"type": "daemon", "connected": false, "error": error})).is_err() {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// The browser no longer reads what we write.
#[derive(Debug)]
struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the browser closed the connection")
    }
}

impl std::error::Error for Gone {}

/// One connection to the daemon: passes its `code` events on to `out` until
/// the daemon closes it.
fn session(socket: &Path, out: &mut impl Write, connected: &mut Option<bool>) -> Result<()> {
    let mut client = Client::connect(socket)?;
    client.request(&Command::Ping)?;
    if *connected != Some(true) {
        *connected = Some(true);
        write_message(out, &json!({"type": "daemon", "connected": true})).map_err(|_| Gone)?;
    }
    client.subscribe(|_, ev| {
        if let DaemonEvent::Code { account, from, subject, code } = ev {
            let msg = json!({"type": "code", "code": code, "from": from, "subject": subject, "account": account});
            write_message(out, &msg).map_err(|_| Gone)?;
        }
        Ok(())
    })
}

fn write_message(out: &mut impl Write, msg: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    out.write_all(&(body.len() as u32).to_ne_bytes())?;
    out.write_all(&body)?;
    out.flush()
}

/// What the browser reads to find and start the host.
fn manifest(binary: &Path) -> Value {
    json!({
        "name": HOST_NAME,
        "description": "Orion Mail: verification codes for the browser extension",
        "path": binary,
        "type": "stdio",
        "allowed_extensions": [EXTENSION_ID],
    })
}

/// Where Firefox looks for the hosts of one user. Always under `~/.mozilla`,
/// also when the profiles live in `~/.config/mozilla` (Firefox 147 and
/// later): the hosts did not move with them, and creating this directory
/// does not make Firefox go back to `~/.mozilla` for the profiles.
fn firefox_hosts_dir() -> Result<PathBuf> {
    Ok(dirs::home_dir().context("no home directory")?.join(".mozilla/native-messaging-hosts"))
}

/// `orion-mail native-host --install`: writes the manifest for this user,
/// pointing at this binary. (A package installs it for everyone instead.)
pub fn install() -> Result<PathBuf> {
    let binary = std::env::current_exe().context("finding the path of orion-mail")?;
    let dir = firefox_hosts_dir()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join(format!("{HOST_NAME}.json"));
    let text = serde_json::to_string_pretty(&manifest(&binary))? + "\n";
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;

    /// Splits what the browser would read back into its messages.
    fn messages(mut bytes: &[u8]) -> Vec<Value> {
        let mut all = Vec::new();
        while !bytes.is_empty() {
            let len = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as usize;
            all.push(serde_json::from_slice(&bytes[4..4 + len]).unwrap());
            bytes = &bytes[4 + len..];
        }
        all
    }

    #[test]
    fn recognises_the_browser() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_browser_invocation(&args(&["/usr/lib/mozilla/native-messaging-hosts/orion_mail.json", EXTENSION_ID])));
        assert!(!is_browser_invocation(&args(&["/tmp/orion_mail.json", "someone@else"])));
        assert!(!is_browser_invocation(&args(&["/tmp/other.json", EXTENSION_ID])));
        assert!(!is_browser_invocation(&args(&["native-host"])));
        assert!(!is_browser_invocation(&args(&[])));
    }

    #[test]
    fn passes_on_codes_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("orion-mail.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let daemon = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut requests = BufReader::new(stream.try_clone().unwrap()).lines();
            for expected in [r#"{"cmd":"ping"}"#, r#"{"cmd":"subscribe"}"#] {
                assert_eq!(requests.next().unwrap().unwrap(), expected);
                writeln!(stream, r#"{{"ok":true}}"#).unwrap();
            }
            writeln!(stream, r#"{{"event":"new_mail","account":"work","mailbox":"INBOX","messages":[{{"from":"a@b.c","subject":"private","date":"today"}}]}}"#).unwrap();
            writeln!(stream, r#"{{"event":"code","account":"work","from":"GitLab <noreply@gitlab.com>","subject":"Your code","code":"482913"}}"#).unwrap();
            // Dropping the stream closes the connection: the session ends.
        });
        let mut out = Vec::new();
        let mut connected = None;
        session(&socket, &mut out, &mut connected).unwrap();
        daemon.join().unwrap();
        assert_eq!(connected, Some(true));
        assert_eq!(
            messages(&out),
            vec![
                json!({"type": "daemon", "connected": true}),
                json!({"type": "code", "code": "482913", "from": "GitLab <noreply@gitlab.com>", "subject": "Your code", "account": "work"}),
            ]
        );
    }

    #[test]
    fn no_daemon_is_an_error_not_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let mut out = Vec::new();
        let mut connected = None;
        assert!(session(&dir.path().join("missing.sock"), &mut out, &mut connected).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn manifest_names_the_extension() {
        let m = manifest(Path::new("/usr/bin/orion-mail"));
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(m["path"], "/usr/bin/orion-mail");
        assert_eq!(m["type"], "stdio");
        assert_eq!(m["allowed_extensions"], json!([EXTENSION_ID]));
    }
}
