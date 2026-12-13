# irkt

A modern terminal IRC client in Rust. Full IRCv3, SASL (PLAIN + EXTERNAL/CertFP),
multi-network, and inline images (Kitty / iTerm2 / Sixel, with a halfblocks fallback).

Built on [`ratatui`](https://ratatui.rs), [`ratatui-image`](https://github.com/ratatui/ratatui-image),
the [`irc`](https://crates.io/crates/irc) protocol crate, and `tokio`.

## Features

- **Multi-network** — connect to several networks at once, one worker per network,
  each with its own identity, auto-join channels, and reconnect/backoff.
- **SASL** — SCRAM-SHA-256 (preferred when offered), PLAIN and EXTERNAL
  (CertFP via a TLS client certificate), `draft/sasl-ir` fast path.
- **Full IRCv3** — message-tags, server-time, account-tag, extended-join,
  account/away/setname/chghost-notify, multi-prefix, userhost-in-names,
  echo-message, labeled-response, cap-notify (live CAP NEW/DEL), STS,
  batch (netsplit/netjoin summaries), `draft/multiline`, `draft/typing`,
  `draft/read-marker`, `draft/message-redaction`, `draft/chathistory`,
  MONITOR presence (buddies and open queries, `extended-monitor`),
  invite-notify, no-implicit-names, standard-replies, `draft/metadata-2`
  (profiles; on soju, `/ignore`, `/mute` and `/pin` sync with
  `soju.im/blocked`/`muted`/`pinned`), reactions (`+draft/react`), and reply
  threading (`+draft/reply`). ISUPPORT (PREFIX/CHANTYPES/CASEMAPPING/MONITOR/CLIENTTAGDENY).
- **Inline images** — URLs in messages are fetched and classified by their
  `Content-Type` (not their file extension, so extension-less imgur/CDN links
  work). Images are drawn inline; the graphics protocol (Kitty, iTerm2, Sixel)
  is auto-detected, falling back to unicode halfblocks. Toggle with `/images`;
  pick how large they are drawn with `/images small|medium|large` (or
  `image_size` in the config).
- **Link previews** — HTML pages become compact cards (OpenGraph / Twitter /
  `<title>` + host). Image-wrapper pages (paste sites) and `og:image`
  thumbnails are promoted to inline images. Toggle with `/unfurl`.
- **Replies & reactions** — threaded replies (`+draft/reply`) render nested
  under their parent message; reactions (`+draft/react`) show as aggregated
  emoji badges beneath the message. Pick the target message with `Alt+↑/↓` —
  `Enter` replies to it, `Alt+R` reacts (emoji via your OS picker).
- **Themes** — `dark` (default), `light`, `nord`, and `terminal` (adapts to
  your terminal's own palette and uses reverse-video highlights, so it stays
  legible on any background). Switch live with `/theme <name>`; the choice
  persists without rewriting your `config.toml`.
- **File uploads** — `/upload <path>` posts a file and drops the resulting
  URL into the composer. Uses the IRC server's advertised **FILEHOST**
  endpoint (`soju.im/FILEHOST`, authenticated with your SASL credentials) by
  default, or a **custom HTTP uploader** (pastebin / `0x0`-style) configured
  under `[upload.custom]`.
- **Quiet busy channels** — hide join/part/quit churn with `/joins` (or
  `hide_join_part` in config), and "*nick* is now known as …" lines only show
  for people who have actually spoken recently, not silent lurkers. Mute a
  specific person with `/ignore <nick>` (hidden entirely) or `/dim <nick>`
  (a soft ignore — their lines stay visible but dimmed).
- **Backlog / history** — on a bouncer (or any server with `draft/chathistory`,
  e.g. soju), irkt pulls the recent backlog when you open a channel or query and
  pages older messages as you scroll to the top — so reconnecting shows the
  conversation you missed instead of an empty buffer.
- **Mention highlights** — lines that mention your nick, or any keyword you set
  (`/highlight add irkt murmur`, or `highlight_keywords` in config), are tinted
  and bump the buffer's mention badge. Word-boundary, case-insensitive.
- **Desktop notifications** — a highlight in a buffer you're *not* currently
  viewing pops a native notification (D-Bus on Linux, Notification Center on
  macOS, toast on Windows). Toggle with `/notify`; off-screen only, so you're
  never notified about the conversation already in front of you.
- **Autocomplete & spell-check** — as you type, a dim **ghost suggestion**
  completes the current `/command`, channel nick, or — for channels with a
  language set — a dictionary word; `Tab` accepts it. With a language set,
  misspelled words are **underlined** live and `Alt+S` replaces the nearest one
  with its top correction (alternatives shown in the status bar). Enable per
  channel with `/lang <code>`; dictionaries are standard hunspell `.dic`/`.aff`
  files (see [Spell-check](#spell-check--autocomplete-dictionaries)).
- **TUI** — network/channel sidebar with unread + mention badges and buddy
  presence, member list with prefixes, topic bar, typing indicator,
  tab-completion (nicks + commands), and scrollback.

## Configuration

On first run, irkt writes a starter config and prints its path
(`~/.config/irkt/config.toml` on Linux, `~/Library/Application Support/irkt/config.toml`
on macOS). Edit it with your nick and server:

```toml
[[network]]
name = "libera"
nickname = "yournick"
server = "irc.libera.chat"
channels = ["#rust"]

# SASL PLAIN
# sasl_username = "youraccount"
# sasl_password = "yourpassword"

# SASL EXTERNAL / CertFP
# client_cert_path = "/absolute/path/to/client.p12"
# client_cert_pass = "non-empty-passphrase"
```

Add more `[[network]]` blocks to connect to multiple networks.

## Keys

| Key | Action |
|-----|--------|
| `Enter` | send message / run command |
| `Tab` | complete nick, `/command`, or file path (after `/upload`) |
| `Ctrl+N` / `Ctrl+P` | next / previous buffer |
| `Ctrl+L` | repaint the whole screen |
| `Alt+1`..`9` | jump to the Nth network |
| `Alt+↑` / `Alt+↓` | select a message (for reply/react); `Esc` deselects |
| `Enter` (with a message selected) | send your text as a threaded reply to it |
| `Alt+R` | react to the selected (or last) message — type/insert an emoji with your OS picker, then `Enter` |
| `Alt+S` | correct the nearest misspelled word (needs `/lang`) |
| `PageUp` / `PageDown` | scroll the buffer |
| `Alt+B` / `Alt+M` | toggle sidebar / member list |
| `Ctrl+A` / `Ctrl+E` | start / end of line |
| `Ctrl+U` / `Ctrl+W` | clear line / delete word |
| `Ctrl+B` / `Ctrl+]` / `Ctrl+_` | bold / italic / underline (press again to switch it off) |
| `Ctrl+K` | color: follow with a number 0-98, or `fg,bg` (e.g. `Ctrl+K` `4,1`) |
| `Ctrl+R` / `Ctrl+O` | reverse video / reset all formatting |
| `Ctrl+C` | quit |

## Commands

`/join /part /msg /query /me /nick /topic /whois /away /mode /kick /invite`
`/raw /names /monitor (/buddy) /setname /close /server /images /unfurl /joins /notify /theme /lang /highlight /ignore /dim /mute /unmute /pin /unpin /upload /mpd /np /react /reply /redact /original /rawlog /profile /quit`

`/mute [target]` silences a conversation's notifications and `/pin [target]`
lists it first in the sidebar (both default to the current buffer). An
invitation lands in the status buffer; a bare `/join` accepts the latest one.

A reply whose original predates the loaded scrollback shows a dim
`↪ reply to an earlier message` hint: select it (`Alt+↑/↓`) and run `/original`
to fetch it (by msgid via `CHATHISTORY AROUND` where the server allows, else by
paging back). `/rawlog` toggles a `*raw*` buffer with the network's wire
traffic (passwords redacted).

On servers with `draft/metadata-2` (e.g. Ergo, not soju), members' display
names and pronouns show under their nick and their avatar before it. Publish
your own with `/profile set display-name|pronouns|avatar|color|homepage|status
<value>` (or `[network.profile]` in config.toml); it's re-sent on every connect,
since servers needn't keep it.

`/ignore [add|del|list|clear] <nick>…` hides a nick's messages entirely (kept,
so `/ignore del` brings them back; on soju it also blocks them there);
`/dim [add|del|list|clear] <nick>…` is a softer version that still shows them
but dimmed (legible, just muted). A bare `/ignore <nick>` or `/dim <nick>` is
shorthand for `add`. Both lists persist to `state.toml` and merge with
`ignored_nicks` / `dimmed_nicks` in `config.toml`.

`/highlight [add|del|clear] <word>…` manages the words (besides your nick) that
tint a line and bump its mention badge — e.g. `/highlight add irkt murmur`.
With no argument it lists them; changes persist to `state.toml` and merge with
any `highlight_keywords` in `config.toml`. Matching is case-insensitive and
word-boundary (so `irkt` won't fire inside `quirkt`).

`/mpd set master.local:6600` points irkt at an [MPD](https://www.musicpd.org)
server (any server: `[password@]host[:port]` or `mpd://host:port`, remembered across sessions; or `mpd = "…"` in
the config). `/mpd` then shows what it is playing, only to you, and `/mpd say`
announces it to the current conversation as a `/me`.

`/np` (and `/np say`) is the same for whatever you are listening with: on Linux
it asks the running media player over MPRIS (Spotify, Firefox, VLC, mpv…) and
falls back to the MPD server when none is playing. Elsewhere it is an alias of
`/mpd`.

`/upload <path>` uploads a file (FILEHOST or a custom uploader) and inserts
its URL into the composer so you can add a caption before sending. The path
argument tab-completes against the filesystem (zsh/vim style): directories get
a trailing `/` and a second Tab descends into them.

By default `/upload` posts to the IRC server's advertised **FILEHOST** endpoint
(authenticating with your SASL credentials). To use a pastebin / `0x0`-style
service instead, set `use_custom = true` and describe it under `[upload.custom]`:

```toml
# x0.at (a 0x0.st clone) — multipart form, replies with the URL as plain text.
[upload]
use_custom = true

  [upload.custom]
  name = "x0.at"
  url = "https://x0.at"
  field = "file"          # multipart field name; empty = send raw bytes
  response_kind = "text"  # how to read the URL back: "text" | "location" | "json"
```

`response_kind` tells irkt where the resulting URL is in the response:

- `text` — the whole response body *is* the URL (x0.at, 0x0.st).
- `location` — read it from the `Location` response header.
- `json` — parse the body as JSON and read `response_key` (default `"url"`).

A couple more shapes:

```toml
# 0x0.st — same as x0.at.
  [upload.custom]
  name = "0x0"
  url = "https://0x0.st"
  field = "file"
  response_kind = "text"

# A token-protected JSON API (e.g. a self-hosted uploader). The token is sent
# as a Bearer header; the URL is read from the named JSON key.
  [upload.custom]
  name = "myhost"
  url = "https://files.example.com/api/upload"
  token = "your-api-token"
  field = "file"
  response_kind = "json"
  response_key = "url"     # e.g. {"url": "https://files.example.com/abc.png"}
```

`/joins [on|off]` toggles whether join/part/quit lines are shown (persisted to
the sidecar `state.toml`, so your `config.toml` is untouched).

`/notify [on|off]` toggles desktop notifications for highlights that arrive in a
buffer you're not viewing (persisted to `state.toml`; `notifications` in
`config.toml` sets the default). On Linux this needs a notification daemon
(GNOME/KDE/dunst/mako); on macOS and Windows the notification may be attributed
to your terminal app rather than "irkt" unless irkt is packaged as a signed
app.

`/lang <code>` sets the spell-check / autocomplete language for the current
channel or query (e.g. `/lang en`, `/lang es`); `/lang off` disables it and
`/lang` alone reports the current setting and the dictionaries available. The
choice is per-buffer and persisted to `state.toml`.

### Spell-check & autocomplete dictionaries

irkt reads standard **hunspell** dictionaries — a `.dic` word list (used for
ghost-text autocomplete) and its matching `.aff` affix file (used for spell
checking and corrections). Drop the pairs into a `dicts/` folder next to your
config:

- Linux: `~/.config/irkt/dicts/`
- macOS: `~/Library/Application Support/irkt/dicts/`

On Linux, the system dictionaries in `/usr/share/hunspell` and
`/usr/share/myspell/dicts` are also picked up automatically. The language code
is the first two letters of the filename, so `en_US.dic`/`en_US.aff` register as
`en`, `es_ES.*` as `es`, and so on. Without a dictionary for a language, `/lang`
will tell you what's installed; with only a `.dic` (no `.aff`) you still get
autocomplete but not spell checking.

`/react <emoji>` and `/reply <text>` act on the **selected** message (chosen
with `Alt+↑/↓`), or the most recent message with a server `msgid` if none is
selected.

Your `config.toml` is never rewritten by the app — its comments are safe. Runtime
changes (e.g. buddies added with `/monitor`) are persisted to a sidecar
`state.toml` next to it.

## Build

```sh
cargo build --release
```

The protocol backend is adapted from the author's graphical IRC client, *murmur*.

## License

MIT — see [LICENSE](LICENSE).
