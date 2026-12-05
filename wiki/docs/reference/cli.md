# Command line

## orion-mail

```
A fast terminal mail client: IMAP, POP3, JMAP and mbox, native HTML and images, OpenPGP with YubiKey

Usage: orion-mail [OPTIONS] [COMMAND]

Commands:
  daemon    Run in the background: sync, detect new mail, notify and serve the local API
  status    Show unread counts from the running daemon
  watch     Print daemon events (new mail, counts, errors) as they happen
  sync      Ask the daemon to check for new mail now
  contacts  Search the address book ([contacts] sources): "Name <email>" lines
  account   Add, sign in, test and list accounts
  help      Print this message or the help of the given subcommand(s)

Options:
  -c, --config <CONFIG>  Configuration file (default: ~/.config/orion-mail/config.toml)
  -m, --mbox <MBOX>      Open an mbox file (or a directory) directly, without a configuration
      --cache <CACHE>    SQLite cache path (default: ~/.cache/orion-mail/cache.sqlite)
      --no-cache         Do not use the local cache
      --print-config     Print an example configuration and exit
      --print-keys       Print the default key bindings (a Markdown table) and exit
      --socket <SOCKET>  Daemon socket (default: $XDG_RUNTIME_DIR/orion-mail.sock, or [daemon] socket)
  -h, --help             Print help
  -V, --version          Print version
```

## orion-mail account

```
Add, sign in, test and list accounts

Usage: orion-mail account [OPTIONS] <COMMAND>

Commands:
  add    Add an account: detects the provider, opens the app-password page or signs in with Microsoft, tests the connection and saves it
  login  Sign in again (expired Microsoft sign-in, new app password)
  test   Connect to the accounts and report mailbox counts
  list   List the configured accounts
  help   Print this message or the help of the given subcommand(s)

Options:
      --socket <SOCKET>  Daemon socket (default: $XDG_RUNTIME_DIR/orion-mail.sock, or [daemon] socket)
  -h, --help             Print help
```

## orion-mail status

```
Show unread counts from the running daemon

Usage: orion-mail status [OPTIONS]

Options:
      --json             Machine-readable JSON
      --waybar           Output for a Waybar custom module ({"text","tooltip","class"})
      --socket <SOCKET>  Daemon socket (default: $XDG_RUNTIME_DIR/orion-mail.sock, or [daemon] socket)
  -h, --help             Print help
```

## orion-mail watch

```
Print daemon events (new mail, counts, errors) as they happen

Usage: orion-mail watch [OPTIONS]

Options:
      --json             One JSON object per line
      --socket <SOCKET>  Daemon socket (default: $XDG_RUNTIME_DIR/orion-mail.sock, or [daemon] socket)
  -h, --help             Print help
```

## orion-mail sync

```
Ask the daemon to check for new mail now

Usage: orion-mail sync [OPTIONS]

Options:
      --socket <SOCKET>  Daemon socket (default: $XDG_RUNTIME_DIR/orion-mail.sock, or [daemon] socket)
  -h, --help             Print help
```

## orion-mail daemon

```
Run in the background: sync, detect new mail, notify and serve the local API

Usage: orion-mail daemon [OPTIONS]

Options:
      --socket <SOCKET>  Daemon socket (default: $XDG_RUNTIME_DIR/orion-mail.sock, or [daemon] socket)
  -h, --help             Print help
```

## orion-mail contacts

```
Search the address book ([contacts] sources): "Name <email>" lines

Usage: orion-mail contacts [OPTIONS] [QUERY]

Arguments:
  [QUERY]  Text to look for (in names and addresses); all contacts if omitted

Options:
      --socket <SOCKET>  Daemon socket (default: $XDG_RUNTIME_DIR/orion-mail.sock, or [daemon] socket)
  -h, --help             Print help
```

