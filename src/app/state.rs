//! Application state: the set of networks, their buffers, and UI focus.

use crate::config::{AppConfig, NetworkConfig};
use crate::images::Images;
use crate::irc::{ISupport, MemberEntry, Outgoing, OutgoingTx};
use crate::theme::Theme;

pub type NetId = usize;

/// Which buffer the user is currently looking at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveBuffer {
    pub net: usize,
    pub buf: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnState {
    Connecting,
    Connected,
    Reconnecting,
    Disconnected,
    Error,
}

impl ConnState {
    pub fn glyph(self) -> char {
        match self {
            ConnState::Connected => '●',
            ConnState::Connecting | ConnState::Reconnecting => '◐',
            ConnState::Disconnected => '○',
            ConnState::Error => '✕',
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    Status,
    Channel,
    Query,
}

/// A clickable target found inside a rendered chat line (see [`App::chat_links`]).
#[derive(Clone, Debug)]
pub enum ClickLink {
    /// A channel name (`#foo`, `##rust`); clicking joins it.
    Channel(String),
    /// An `http(s)://` URL; clicking opens it in the system browser.
    Url(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Message,
    Action,
    Notice,
    System,
    Join,
    Part,
    Quit,
    Self_,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub time: String,
    pub kind: LineKind,
    pub from: String,
    pub text: String,
    pub msgid: Option<String>,
    /// Set when `from`/text mentions us — used to tint the line.
    pub highlight: bool,
    /// `+draft/reply` parent msgid, when this message is a threaded reply.
    pub reply_to: Option<String>,
    /// Full ISO8601 `server-time` of the message, when present. Used to place the
    /// read-marker separator and to pick the timestamp for an outgoing MARKREAD.
    /// `None` for locally-generated lines (our echoes, join/part/system churn).
    pub ts_iso: Option<String>,
    /// mIRC formatting (bold, colors…) over `text`, which is kept plain.
    pub fmt: crate::format::Runs,
}

impl Line {
    pub fn system(text: impl Into<String>) -> Self {
        Line {
            time: String::new(),
            kind: LineKind::System,
            from: "*".into(),
            text: text.into(),
            msgid: None,
            highlight: false,
            reply_to: None,
            ts_iso: None,
            fmt: Vec::new(),
        }
    }

    /// Lift mIRC formatting codes out of `text` into `fmt`, for lines built
    /// from raw wire text or from what the user typed.
    pub fn formatted(mut self) -> Self {
        let (plain, fmt) = crate::format::parse(&self.text);
        self.text = plain;
        self.fmt = fmt;
        self
    }
}

#[derive(Clone, Debug)]
pub struct Buffer {
    pub name: String,
    pub kind: BufferKind,
    pub lines: Vec<Line>,
    /// Rows scrolled up from the bottom. 0 = pinned to the latest line.
    pub scroll: usize,
    pub unread: u32,
    pub mentions: u32,
    pub topic: Option<String>,
    /// Nicks currently typing (draft/typing) with the instant their last
    /// `+typing=active` arrived, most-recent last. The timestamp lets us expire
    /// a stale indicator if the peer's `done` is lost (or it just vanishes).
    pub typing: Vec<(String, std::time::Instant)>,
    /// Reactions keyed by the reacted message's msgid: emoji -> nicks.
    pub reactions: std::collections::HashMap<String, Vec<(String, Vec<String>)>>,
    /// Reverse index: the reaction TAGMSG's own msgid -> (reacted msgid, emoji,
    /// nick). An "unreact" arrives as a REDACT of that reaction message, so this
    /// lets us undo the exact reaction without a part/rejoin.
    pub react_index: std::collections::HashMap<String, (String, String, String)>,
    /// The msgid of the currently selected message (for reply/react), if any.
    /// Stored by msgid (not index) so it survives buffer truncation.
    pub selection: Option<String>,
    /// ISO8601 `server-time` of the last-read message. A "new messages" separator
    /// is drawn before the first line newer than this. Advanced when we leave the
    /// buffer and by inbound `MARKREAD` sync (via soju), so read state follows you
    /// across devices. `None` means nothing is marked (no separator).
    pub read_marker: Option<String>,
    /// CHATHISTORY messages collected during an open `chathistory` batch, in
    /// chronological order; prepended to `lines` when the batch closes.
    pub history_stage: Vec<Line>,
    /// ISO8601 `time` of the oldest message in the current open batch (the
    /// first one received), captured for ordering/anchoring.
    pub history_stage_oldest_ts: Option<String>,
    /// ISO8601 `time` of the oldest history message loaded so far — the anchor
    /// for the next `CHATHISTORY BEFORE` page.
    pub oldest_history_ts: Option<String>,
    /// True once we've requested the initial `CHATHISTORY LATEST` for this buffer.
    pub history_loaded: bool,
    /// A CHATHISTORY request is in flight (suppresses duplicate requests).
    pub history_loading: bool,
    /// The server has no older history for this buffer; stop paging.
    pub history_exhausted: bool,
    /// Set by the renderer when the viewport is scrolled to the very top, so the
    /// main loop can fetch an older page. Cleared once acted on.
    pub request_older: bool,
    /// Server time of the newest line held when the connection dropped. After
    /// reconnecting, the gap is fetched with `CHATHISTORY AFTER` this, paging
    /// forward while pages come back full.
    pub catchup_from: Option<String>,
    /// Catch-up pages fetched so far this reconnect; non-zero while one is in
    /// flight (its batch then isn't an initial/scroll-up page).
    pub catchup_pages: u8,
    /// Originals of replies that predate the scrollback, fetched on demand
    /// with `/original` (CHATHISTORY AROUND) and quoted above the reply.
    pub reply_context: std::collections::HashMap<String, Line>,
    /// msgid whose `CHATHISTORY AROUND` batch is in flight: that batch goes
    /// to `reply_context`, not into the timeline.
    pub around_pending: Option<String>,
    /// Paging back for a reply's original on a timestamp-only server:
    /// (msgid, pages left).
    pub seek_original: Option<(String, u8)>,
    /// Joined under `no-implicit-names` and the roster hasn't been asked for
    /// yet: NAMES (+ WHO) goes out the first time the channel is viewed.
    pub names_pending: bool,
}

impl Buffer {
    pub fn new(name: impl Into<String>, kind: BufferKind) -> Self {
        Buffer {
            name: name.into(),
            kind,
            lines: Vec::new(),
            scroll: 0,
            unread: 0,
            mentions: 0,
            topic: None,
            typing: Vec::new(),
            reactions: std::collections::HashMap::new(),
            react_index: std::collections::HashMap::new(),
            selection: None,
            read_marker: None,
            history_stage: Vec::new(),
            history_stage_oldest_ts: None,
            oldest_history_ts: None,
            history_loaded: false,
            history_loading: false,
            history_exhausted: false,
            request_older: false,
            catchup_from: None,
            catchup_pages: 0,
            names_pending: false,
            reply_context: Default::default(),
            around_pending: None,
            seek_original: None,
        }
    }

    /// Line indices of selectable messages (those carrying a server msgid),
    /// in chronological order.
    fn selectable(&self) -> Vec<usize> {
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.msgid.is_some())
            .map(|(i, _)| i)
            .collect()
    }

    /// The line index of the currently selected message, if it's still present.
    pub fn selected_index(&self) -> Option<usize> {
        let sel = self.selection.as_deref()?;
        self.lines.iter().position(|l| l.msgid.as_deref() == Some(sel))
    }

    /// The author of the selected message, if any.
    pub fn selected_from(&self) -> Option<&str> {
        self.selected_index().map(|i| self.lines[i].from.as_str())
    }

    /// Move the selection. `delta < 0` moves to older messages (Alt+Up),
    /// `delta > 0` to newer (Alt+Down). From no selection, Up grabs the most
    /// recent message; moving past the newest clears the selection.
    pub fn move_selection(&mut self, delta: i32) {
        let sel = self.selectable();
        if sel.is_empty() {
            self.selection = None;
            return;
        }
        let set = |b: &mut Buffer, idx: usize| {
            b.selection = b.lines[idx].msgid.clone();
        };
        match self.selected_index() {
            None => {
                if delta < 0 {
                    set(self, *sel.last().unwrap());
                }
            }
            Some(cur) => {
                let pos = sel.iter().position(|&i| i == cur).unwrap_or(0);
                let np = pos as i32 + delta;
                if np < 0 {
                    set(self, sel[0]);
                } else if np as usize >= sel.len() {
                    self.selection = None; // moved past the newest -> deselect
                } else {
                    set(self, sel[np as usize]);
                }
            }
        }
    }

    /// Record a reaction `emoji` from `nick` to the message `msgid` (deduped).
    /// `react_msgid` is the reaction TAGMSG's own id, if the server tagged it —
    /// indexing it lets a later REDACT ("unreact") undo this exact reaction.
    pub fn add_reaction(&mut self, msgid: String, emoji: String, nick: String, react_msgid: Option<String>) {
        if let Some(rid) = react_msgid {
            self.react_index.insert(rid, (msgid.clone(), emoji.clone(), nick.clone()));
        }
        let entry = self.reactions.entry(msgid).or_default();
        if let Some((_, nicks)) = entry.iter_mut().find(|(e, _)| *e == emoji) {
            if !nicks.iter().any(|n| n.eq_ignore_ascii_case(&nick)) {
                nicks.push(nick);
            }
        } else {
            entry.push((emoji, vec![nick]));
        }
    }

    /// Undo the reaction carried by the reaction message `react_msgid` (an
    /// "unreact", delivered as a REDACT of that message). Prunes the nick, then
    /// the emoji group and the message entry if they become empty. Returns true
    /// if a reaction was actually removed.
    pub fn remove_reaction_by_msgid(&mut self, react_msgid: &str) -> bool {
        let Some((msgid, emoji, nick)) = self.react_index.remove(react_msgid) else {
            return false;
        };
        if let Some(groups) = self.reactions.get_mut(&msgid) {
            if let Some(pos) = groups.iter().position(|(e, _)| *e == emoji) {
                groups[pos].1.retain(|n| !n.eq_ignore_ascii_case(&nick));
                if groups[pos].1.is_empty() {
                    groups.remove(pos);
                }
            }
            if groups.is_empty() {
                self.reactions.remove(&msgid);
            }
        }
        true
    }

    /// ISO8601 `server-time` of the most recent line that carries one. Used as
    /// the read position to freeze on leave and to send in MARKREAD.
    pub fn latest_ts(&self) -> Option<String> {
        self.lines.iter().rev().find_map(|l| l.ts_iso.clone())
    }

    /// True if `nick` authored a message or action within the last `window`
    /// lines of this buffer. Used to decide whether a nick-change is worth
    /// surfacing here (people who never talk generate pure noise).
    pub fn spoke_recently(&self, nick: &str, window: usize) -> bool {
        self.lines.iter().rev().take(window).any(|l| {
            matches!(l.kind, LineKind::Message | LineKind::Action | LineKind::Self_)
                && l.from.eq_ignore_ascii_case(nick)
        })
    }

    pub fn push(&mut self, line: Line) {
        // Keep the view pinned to the bottom unless the user scrolled up.
        self.lines.push(line);
        if self.lines.len() > 5000 {
            let drop = self.lines.len() - 5000;
            self.lines.drain(0..drop);
        }
    }
}

pub struct Network {
    pub id: NetId,
    pub cfg: NetworkConfig,
    pub out: OutgoingTx,
    pub conn: ConnState,
    /// Our current nick on this network.
    pub nick: String,
    pub isupport: ISupport,
    pub caps: Vec<String>,
    /// buffers[0] is always the status buffer.
    pub buffers: Vec<Buffer>,
    /// Channel (lowercased) -> member list.
    pub members: std::collections::HashMap<String, Vec<MemberEntry>>,
    /// Buddies currently online (from MONITOR).
    pub online_buddies: std::collections::HashSet<String>,
    /// MONITORed nicks (lowercased) reported away via extended-monitor or
    /// away-notify.
    pub away_nicks: std::collections::HashSet<String>,
    /// Nicks (lowercased) this connection has asked the server to MONITOR.
    pub monitored: std::collections::HashSet<String>,
    /// Past end-of-MOTD on the current connection.
    pub registered: bool,
    /// Replies we've sent that are awaiting their echo, so we can re-apply the
    /// `reply_to` locally if the server doesn't echo the `+draft/reply` tag
    /// back (some networks strip client-only tags). (target_lc, text, parent_msgid).
    pub pending_replies: Vec<(String, String, String)>,
    /// The server has sent `draft/chathistory-end` at least once. From then on
    /// only that tag (or an empty page) ends history; a short page doesn't,
    /// since servers like Ergo return short pages mid-history.
    pub history_end_tag_seen: bool,
    /// `/rawlog` is on: wire traffic goes to the `*raw*` buffer.
    pub raw_log: bool,
    /// Channel of the latest invitation for us: a bare `/join` accepts it.
    pub last_invite: Option<String>,
    /// `/mute`d conversations (lowercased): no desktop notifications.
    pub muted: std::collections::HashSet<String>,
    /// `/pin`ned conversations (lowercased): listed first in the sidebar.
    pub pinned: std::collections::HashSet<String>,
    /// Per soju key, the targets set there at the last sync (persisted): the
    /// common ancestor of the three-way merge on connect.
    pub meta_synced: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// draft/metadata-2 sync state for the current connection.
    pub meta: super::metadata::MetaSync,
    /// Other users' profile metadata, by lowercased nick: key → value.
    pub user_meta: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
}

impl Network {
    /// The server won't push NAMES on JOIN; we ask for it on demand.
    pub fn no_implicit_names(&self) -> bool {
        self.caps.iter().any(|c| c == "no-implicit-names" || c == "soju.im/no-implicit-names")
    }
}

impl Network {
    pub fn new(id: NetId, cfg: NetworkConfig, out: OutgoingTx) -> Self {
        let nick = cfg.nickname.clone();
        let status = Buffer::new(format!("({})", cfg.name), BufferKind::Status);
        Network {
            id,
            cfg,
            out,
            conn: ConnState::Connecting,
            nick,
            isupport: ISupport::default(),
            caps: Vec::new(),
            buffers: vec![status],
            members: std::collections::HashMap::new(),
            online_buddies: std::collections::HashSet::new(),
            away_nicks: std::collections::HashSet::new(),
            monitored: std::collections::HashSet::new(),
            registered: false,
            pending_replies: Vec::new(),
            history_end_tag_seen: false,
            raw_log: false,
            last_invite: None,
            muted: Default::default(),
            pinned: Default::default(),
            meta_synced: Default::default(),
            meta: Default::default(),
            user_meta: Default::default(),
        }
    }

    pub fn status_mut(&mut self) -> &mut Buffer {
        &mut self.buffers[0]
    }

    /// Find a buffer index by case-insensitive name, or create it.
    pub fn ensure_buffer(&mut self, name: &str, kind: BufferKind) -> usize {
        if let Some(i) = self
            .buffers
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(name))
        {
            return i;
        }
        self.buffers.push(Buffer::new(name, kind));
        self.buffers.len() - 1
    }

    pub fn find_buffer(&self, name: &str) -> Option<usize> {
        self.buffers
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(name))
    }

    pub fn is_channel(&self, name: &str) -> bool {
        let chantypes = if self.isupport.chantypes.is_empty() {
            "#&"
        } else {
            &self.isupport.chantypes
        };
        name.chars().next().map(|c| chantypes.contains(c)).unwrap_or(false)
    }
}

pub struct App {
    pub networks: Vec<Network>,
    pub active: ActiveBuffer,
    /// The active buffer as of the last main-loop tick. Diffing it against
    /// `active` tells us when the user left a buffer, so we can freeze its read
    /// marker (see [`Self::freeze_left_buffer_marker`]).
    pub last_active: ActiveBuffer,
    pub input: String,
    /// Cursor position as a byte offset into `input`.
    pub cursor: usize,
    pub should_quit: bool,
    /// Ctrl+L: wipe the screen and repaint every cell on the next frame.
    pub force_repaint: bool,
    pub show_members: bool,
    pub show_sidebar: bool,
    pub inline_images: bool,
    pub image_size: crate::config::ImageSize,
    pub link_previews: bool,
    /// Hide join/part/quit lines in channel buffers (toggle with `/joins`).
    pub hide_join_part: bool,
    /// Send a desktop notification for a private message, or a highlight in an
    /// inactive buffer (toggle with `/notify`).
    pub notifications: bool,
    /// File-upload backend config (`/upload`).
    pub upload_cfg: crate::config::UploadConfig,
    /// True while an upload is in flight (prevents overlapping uploads).
    pub uploading: bool,
    /// Channel an upload task reports its result back on. Set by `main` after
    /// construction; `None` in tests (uploads become no-ops).
    pub up_tx: Option<tokio::sync::mpsc::Sender<crate::upload::UploadMsg>>,
    /// The MPD server `/mpd` asks, as `[password@]host[:port]`.
    pub mpd_addr: Option<String>,
    /// Channel a `/mpd` query reports back on; `None` in tests.
    pub mpd_tx: Option<tokio::sync::mpsc::Sender<crate::mpd::MpdMsg>>,
    /// When true, the composer's next submission is an emoji reaction to the
    /// selected (or last) message rather than a normal message.
    pub react_mode: bool,
    /// Last time we sent a `+typing=active` notification, to throttle to the
    /// spec's "at most every 3s". `None` means we're not currently typing.
    pub typing_throttle: Option<std::time::Instant>,
    /// Transient status-bar message.
    pub status_msg: Option<String>,
    /// Tab-completion state: (anchor byte offset, candidates, index).
    pub completion: Option<Completion>,
    /// Inline-image fetch cache + terminal-graphics picker.
    pub images: Images,
    /// Active color theme.
    pub theme: Theme,
    /// Dictionary words for ghost-text completion, keyed by lang code ("en").
    /// Loaded once at startup; empty when no `.dic` files are found.
    pub dict_words: crate::dict::Words,
    /// Hunspell spell checkers keyed by lang code. Only langs with a matching
    /// `.aff`+`.dic` pair get one.
    pub spellers: crate::spell::Spellers,
    /// Per-buffer language for spell-check/autocomplete, set with `/lang`.
    /// Keyed by `"<network>/<channel-lowercased>"` (see `App::lang_key`).
    pub channel_langs: std::collections::HashMap<String, String>,
    /// Words (besides your nick) that trigger a mention highlight. Seeded from
    /// `config.highlight_keywords`, edited live with `/highlight`.
    pub highlight_keywords: Vec<String>,
    /// Nicks hidden entirely from every buffer. Seeded from
    /// `config.ignored_nicks`, edited live with `/ignore`.
    pub ignored_nicks: Vec<String>,
    /// Nicks whose lines render dimmed (a soft ignore). Seeded from
    /// `config.dimmed_nicks`, edited live with `/dim`.
    pub dimmed_nicks: Vec<String>,
    /// Clickable sidebar buffer rows, recorded each draw for mouse hit-testing:
    /// `(screen row y, network index, buffer index)`. Empty when the sidebar is
    /// hidden. Only populated/used when `mouse = true`.
    pub sidebar_rows: Vec<(u16, usize, usize)>,
    /// Width in columns of the sidebar's clickable area (its inner width, from
    /// x=0). A click with `x < sidebar_w` is inside the sidebar. 0 when hidden.
    pub sidebar_w: u16,
    /// Clickable chat message rows, recorded each draw for mouse hit-testing:
    /// `(screen row y, msgid)`. Only rows of selectable (msgid-carrying) messages
    /// currently on screen. Only populated/used when `mouse = true`.
    pub chat_rows: Vec<(u16, String)>,
    /// Horizontal extent `(x_start, x_end)` of the chat message area, so a click
    /// is only treated as a message hit when `x_start <= x < x_end`.
    pub chat_x: (u16, u16),
    /// Clickable spans inside chat lines, recorded each draw: `(screen row y,
    /// col_start, col_end, target)` with `col_start <= x < col_end`. Lets a click
    /// on a `#channel` join it or on a URL open it. Only used when `mouse = true`.
    pub chat_links: Vec<(u16, u16, u16, ClickLink)>,
    /// Clickable member-list rows, recorded each draw for mouse hit-testing:
    /// `(screen row y, nick)`. Empty when the member panel is hidden. Only
    /// populated/used when `mouse = true`.
    pub member_rows: Vec<(u16, String)>,
    /// Horizontal extent `(x_start, x_end)` of the member panel's clickable area.
    pub member_x: (u16, u16),
    /// URLs of animated images drawn in the last chat frame (i.e. currently
    /// visible), so the frame clock advances and redraws only those. Rebuilt
    /// every frame.
    pub visible_anims: Vec<String>,
}

pub struct Completion {
    pub start: usize,
    pub candidates: Vec<String>,
    pub index: usize,
    pub suffix: String,
}

impl App {
    pub fn new(config: AppConfig, images: Images) -> Self {
        let inline_images = config.inline_images;
        let image_size = config.image_size;
        let link_previews = config.link_previews;
        let hide_join_part = config.hide_join_part;
        let notifications = config.notifications;
        let upload_cfg = config.upload.clone();
        // The config template ships `[""]` placeholders: drop blank entries.
        let nonblank = |v: &[String]| -> Vec<String> {
            v.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).map(str::to_string).collect()
        };
        let highlight_keywords = nonblank(&config.highlight_keywords);
        let ignored_nicks = nonblank(&config.ignored_nicks);
        let dimmed_nicks = nonblank(&config.dimmed_nicks);
        let theme = Theme::by_name(config.theme.as_deref().unwrap_or("dark"));
        App {
            networks: Vec::new(),
            active: ActiveBuffer { net: 0, buf: 0 },
            last_active: ActiveBuffer { net: 0, buf: 0 },
            input: String::new(),
            cursor: 0,
            should_quit: false,
            force_repaint: false,
            show_members: true,
            show_sidebar: true,
            inline_images,
            image_size,
            link_previews,
            hide_join_part,
            notifications,
            upload_cfg,
            uploading: false,
            up_tx: None,
            mpd_addr: config.mpd.clone().filter(|a| !a.trim().is_empty()),
            mpd_tx: None,
            react_mode: false,
            typing_throttle: None,
            status_msg: None,
            completion: None,
            images,
            theme,
            dict_words: std::collections::HashMap::new(),
            spellers: std::collections::HashMap::new(),
            channel_langs: std::collections::HashMap::new(),
            highlight_keywords,
            ignored_nicks,
            dimmed_nicks,
            sidebar_rows: Vec::new(),
            sidebar_w: 0,
            chat_rows: Vec::new(),
            chat_x: (0, 0),
            chat_links: Vec::new(),
            member_rows: Vec::new(),
            member_x: (0, 0),
            visible_anims: Vec::new(),
        }
    }

    /// Switch the active buffer to `(net, buf)` if it exists, marking it read.
    /// Used by mouse clicks on the sidebar.
    pub fn select_buffer(&mut self, net: usize, buf: usize) {
        if self.networks.get(net).and_then(|n| n.buffers.get(buf)).is_some() {
            self.active = ActiveBuffer { net, buf };
            self.mark_active_read();
        }
    }

    /// Open (or focus) a private-message buffer with `nick` on the active
    /// network. Used by mouse clicks on the member list.
    pub fn open_query(&mut self, nick: &str) {
        let ni = self.active.net;
        if self.networks.get(ni).is_none() {
            return;
        }
        let bi = self.networks[ni].ensure_buffer(nick, BufferKind::Query);
        self.active = ActiveBuffer { net: ni, buf: bi };
        self.mark_active_read();
    }

    pub fn net(&self, id: NetId) -> Option<usize> {
        self.networks.iter().position(|n| n.id == id)
    }

    pub fn active_net(&self) -> Option<&Network> {
        self.networks.get(self.active.net)
    }

    pub fn active_net_mut(&mut self) -> Option<&mut Network> {
        self.networks.get_mut(self.active.net)
    }

    pub fn active_buffer(&self) -> Option<&Buffer> {
        self.active_net().and_then(|n| n.buffers.get(self.active.buf))
    }

    pub fn active_buffer_mut(&mut self) -> Option<&mut Buffer> {
        let b = self.active.buf;
        self.active_net_mut().and_then(|n| n.buffers.get_mut(b))
    }

    /// The display name of the active buffer (channel, nick, or status).
    pub fn active_target(&self) -> Option<String> {
        self.active_buffer().map(|b| b.name.clone())
    }

    /// Clamp `active` to a valid (net, buf) pair, e.g. after closing a buffer.
    pub fn clamp_active(&mut self) {
        if self.networks.is_empty() {
            self.active = ActiveBuffer { net: 0, buf: 0 };
            return;
        }
        if self.active.net >= self.networks.len() {
            self.active.net = self.networks.len() - 1;
        }
        let nbuf = self.networks[self.active.net].buffers.len();
        if self.active.buf >= nbuf {
            self.active.buf = nbuf.saturating_sub(1);
        }
    }

    /// Mark the active buffer read: clear its unread/mention badges and, if it
    /// had unread traffic, sync the read position outward with MARKREAD so other
    /// clients on the same bouncer (soju) advance too. The on-screen "new
    /// messages" separator is *not* moved here — it advances only on leave (see
    /// [`Self::freeze_left_buffer_marker`]) so you can still see where you were.
    pub fn mark_active_read(&mut self) {
        let (ni, bi) = (self.active.net, self.active.buf);
        let Some(net) = self.networks.get_mut(ni) else { return };
        let Some(buf) = net.buffers.get_mut(bi) else { return };
        let had_unread = buf.unread > 0;
        buf.unread = 0;
        buf.mentions = 0;
        if had_unread
            && net.caps.iter().any(|c| c == "draft/read-marker")
            && let Some(ts) = buf.latest_ts()
        {
            let target = buf.name.clone();
            let _ = net.out.try_send(Outgoing::MarkRead { target, timestamp: Some(ts) });
        }
    }

    /// When the active buffer changes, freeze the *left* buffer's read marker at
    /// its latest message. Next time you open it, the "new messages" separator
    /// sits right below everything you'd already seen. Call once per main-loop
    /// iteration. Returns true if a marker moved (a redraw hint).
    pub fn freeze_left_buffer_marker(&mut self) -> bool {
        if self.last_active == self.active {
            return false;
        }
        let ActiveBuffer { net, buf } = self.last_active;
        self.last_active = self.active;
        if let Some(b) = self.networks.get_mut(net).and_then(|n| n.buffers.get_mut(buf))
            && let Some(ts) = b.latest_ts()
            && b.read_marker.as_deref() != Some(ts.as_str())
        {
            b.read_marker = Some(ts);
            return true;
        }
        false
    }

    /// Move to the next/previous buffer, flattened across all networks.
    pub fn cycle_buffer(&mut self, forward: bool) {
        let flat = self.flat_buffers();
        if flat.is_empty() {
            return;
        }
        let cur = flat
            .iter()
            .position(|&(n, b)| n == self.active.net && b == self.active.buf)
            .unwrap_or(0);
        let next = if forward {
            (cur + 1) % flat.len()
        } else {
            (cur + flat.len() - 1) % flat.len()
        };
        let (n, b) = flat[next];
        self.active = ActiveBuffer { net: n, buf: b };
        self.mark_active_read();
    }

    fn flat_buffers(&self) -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        for (ni, net) in self.networks.iter().enumerate() {
            for bi in 0..net.buffers.len() {
                v.push((ni, bi));
            }
        }
        v
    }
}
