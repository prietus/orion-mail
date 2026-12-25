# Daemon and status bars

`orion-mail daemon` runs the same account threads as the interface, without a
screen. It:

- syncs your accounts and watches the **watched** folders for new mail
  (`watch = ["INBOX"]` per account by default, `["*"]` for all), instantly
  with IMAP IDLE;
- sends desktop notifications (`notify-send`);
- runs an optional `on_new_mail` hook;
- answers a small JSON API on a Unix socket, for status bars and scripts.

The first sync after starting only records what is there (no notification
storm).

## Starting it

From your window manager's startup — for example
[rivermonad](https://rivermonad.priet.us)'s `startupHook`:

```haskell
spawnOnce "orion-mail daemon"
```

or as a systemd user service:

```sh
sed 's|%h/.cargo/bin/orion-mail|%h/.local/bin/orion-mail|' contrib/orion-mail.service > ~/.config/systemd/user/orion-mail.service
systemctl --user daemon-reload
systemctl --user enable --now orion-mail.service
```

!!! warning "After updating Orion"
    Restart the daemon (`pkill -x orion-mail; orion-mail daemon &`) so the interface
    and the daemon are the same version.

## From the shell

```sh
orion-mail status              # unread per account and folder
orion-mail status --json       # everything, as JSON
orion-mail status --waybar     # for a status bar (see below)
orion-mail watch               # print events as they happen
orion-mail sync                # check for new mail now
```

## Status bars

### The tray icon

The daemon puts an icon in the system tray (the StatusNotifierItem protocol),
so any bar with a tray shows it without configuration: Waybar's `tray`
module, waymobar, quickshell, KDE Plasma, GNOME with the AppIndicator
extension, swaybar…

- An envelope: coloured and with a dot while there is unread mail in the
  watched folders, and with a red dot when an account has an error.
- The tooltip lists the newest unread messages.
- A click opens Orion in your terminal; a middle click checks for new mail.

The icon is Orion's own (an SVG): a grey envelope, which takes the accent of
your theme (`[ui] accent`) while there is unread mail. With
`tray_icon = "theme"` it uses your icon theme's symbolic icons
(`mail-unread-symbolic`, `mail-read-symbolic`) instead: right for bars that
recolour them to match (Waybar), black on bars that do not.

```toml
[daemon]
tray = true                         # false: no tray icon
tray_command = "foot orion-mail"    # what a click runs
tray_icon = "orion"                 # or "theme"
```

Without `tray_command`, Orion uses `xdg-terminal-exec`, then `$TERMINAL`,
then the first terminal it finds.

### A module with the unread count

For a count in the bar itself, or a popover of your own:

`orion-mail status --waybar` prints one line of JSON:

```json
{"text":"✉ 3","tooltip":"…","class":"unread","unread":3,"messages":[…],"errors":[]}
```

- `class`: `idle`, `unread`, `error` or `offline` (daemon not running).
- `messages`: the newest unread messages of the watched folders (account,
  folder, from, subject, date), for bars that build their own popover.
- `tooltip`: those messages as plain text; empty when there is nothing new.

When you read or flag mail in Orion, it tells the daemon, so the bar follows
at once.

### Waybar

`contrib/waybar.jsonc`:

```jsonc
"custom/mail": {
    "exec": "orion-mail status --waybar",
    "return-type": "json",
    "interval": 30,
    "on-click": "orion-mail sync",
    "format": "{}"
}
```

### waymobar

`contrib/waymobar.hs` is a widget for
[waymobar](https://github.com/prietus/waymobar): an envelope with the unread
count, and on hover the new messages (subject, sender, folder). A click opens
Orion in foot.

## Verification codes

With `copy_codes`, when a new message brings a verification code ("your
code is 123456"), the daemon copies it to the clipboard and shows it in the
notification: paste it where it was asked for, without opening the mail.

```toml
[daemon]
copy_codes = true
# copy_command = "wl-copy --sensitive"   # default: wl-copy, else xclip or xsel
```

- Only messages that talk about verification, with the code next to a word
  like "code" or "PIN", are taken: a wrong guess is worse than none.
- The message is read for it, but stays unread. Encrypted mail is not
  opened, and only the newest messages of a sync are looked at.
- The code is handed to the clipboard program on its standard input.
  Clipboard managers keep a history: `wl-copy --sensitive` (wl-clipboard 2.3)
  marks the code so that they skip it (cliphist does). Do not use
  `--paste-once` with a clipboard manager: it takes the only paste and the
  clipboard is empty when you get to it.
- It is also an event of the API (`{"event":"code",…}`), for your own scripts.

### In the browser

With the Firefox extension in `contrib/browser`, the code shows up at the
field that asks for it (above it, clear of your password manager's list), like the codes of Messages and Mail in Safari: click
it, or press ++down++ and ++enter++. Nothing is filled in on its own, and the
list says who sent the code, so that you notice a page asking for a code that
is not its own.

```
daemon ──socket──► orion-mail native-host ──stdin/stdout──► extension ──► the field
```

An extension cannot open the daemon's socket, so Firefox starts `orion-mail`
itself as a *native messaging host*; it passes on the `code` events and
nothing else of your mail. Codes are kept in memory for five minutes, go only
to a page where a code field has the focus, and are dropped once used.

1. `copy_codes = true`, as above, and the daemon running.
2. Tell Firefox where the host is. The Arch package does it for everyone;
   otherwise:

    ```sh
    orion-mail native-host --install    # writes ~/.mozilla/native-messaging-hosts/orion_mail.json
    ```

3. Install the extension. To try it, open `about:debugging` → *This Firefox*
   → *Load Temporary Add-on* and choose `contrib/browser/extension/manifest.json`
   (until Firefox is closed). To keep it, Firefox wants it signed, which is
   free and automatic for an extension of your own
   ([API keys](https://addons.mozilla.org/developers/addon/api/key/)):

    ```sh
    cd contrib/browser/extension
    npx web-ext sign --channel unlisted --api-key "$AMO_JWT_ISSUER" --api-secret "$AMO_JWT_SECRET"
    # then open the .xpi it leaves in web-ext-artifacts/ with Firefox
    ```

A field counts as a code field when it says so (`autocomplete="one-time-code"`),
when its name or label does ("verification code", "OTP", "PIN"; not "ZIP
code" or "promo code"), or when it is one of four to eight one-character
boxes. If the list does not appear: `orion-mail watch` must print the `code`
when the mail arrives, and the extension's console (`about:debugging` →
*Inspect*) says whether it reached the host and the daemon.

## The hook

```toml
[daemon]
on_new_mail = "notify-send \"$ORION_FROM\" \"$ORION_SUBJECT\""
```

The details arrive as environment variables — `ORION_ACCOUNT`,
`ORION_MAILBOX`, `ORION_COUNT`, `ORION_FROM`, `ORION_SUBJECT`,
`ORION_UNREAD` — and are never pasted into the command, so a crafted subject
cannot inject shell code.

## The API

A Unix socket at `$XDG_RUNTIME_DIR/orion-mail.sock` (only accessible by you),
JSON, one object per line:

```sh
$ echo '{"cmd":"status"}' | socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/orion-mail.sock
{"ok":true,"status":{"version":"0.1.0","unread":3,"accounts":[…],"messages":[…]}}
```

| Request | Reply |
|---|---|
| `{"cmd":"status"}` | accounts, folders (total/unread/watched), last sync, errors, unread messages |
| `{"cmd":"sync"}` | checks every account now |
| `{"cmd":"reload"}` | re-reads the counts from the shared cache, without network |
| `{"cmd":"restart"}` | starts anew, reading the configuration again |
| `{"cmd":"subscribe"}` | then a stream of `new_mail`, `counts`, `error` and `code` events |
| `{"cmd":"ping"}` | `{"ok":true}` |
