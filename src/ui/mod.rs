//! Terminal rendering. A single `draw` entry point lays out the sidebar, chat
//! view, member list, input line, and status bar from [`App`] state. Every
//! color comes from `app.theme` (see [`crate::theme`]).

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line as RLine, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui_image::{Resize, StatefulImage};
use unicode_width::UnicodeWidthStr;

use crate::app::state::*;
use crate::format::{self, Fmt};
use crate::images::{extract_urls, ImageState};
use crate::theme::Theme;

/// Left indent for inline images / card thumbnails, so they sit under the
/// message body (matching the link-card text indent) rather than flush-left.
const IMAGE_INDENT: u16 = 8;
/// A link-card's og:image is only a thumbnail, so it's drawn much smaller than
/// a directly-pasted image: narrow and capped to a few rows.
const CARD_THUMB_COLS: u16 = 22;
const CARD_THUMB_MAX_ROWS: u16 = 6;

/// Renders the whole UI and returns where the terminal cursor should sit (the
/// input line), which the caller's [`crate::draw::Drawer`] applies after flushing.
pub fn draw(f: &mut Frame, app: &mut App) -> Option<(u16, u16)> {
    let area = f.area();
    // Rows: main | input | statusbar.
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    let main = rows[0];
    let input_row = rows[1];
    let status_row = rows[2];

    // Columns: sidebar | chat | members.
    let active_is_channel = matches!(app.active_buffer().map(|b| b.kind), Some(BufferKind::Channel));
    let mut constraints = Vec::new();
    if app.show_sidebar {
        constraints.push(Constraint::Length(22));
    }
    constraints.push(Constraint::Min(10));
    let show_members = app.show_members && active_is_channel;
    if show_members {
        constraints.push(Constraint::Length(18));
    }
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints(constraints)
        .split(main);

    let mut idx = 0;
    if app.show_sidebar {
        draw_sidebar(f, cols[idx], app);
        idx += 1;
    } else {
        // No sidebar this frame: drop any stale click targets so a click can't
        // hit a row that's no longer on screen.
        app.sidebar_rows.clear();
        app.sidebar_w = 0;
    }
    let chat_area = cols[idx];
    idx += 1;
    draw_chat(f, chat_area, app);
    if show_members {
        draw_members(f, cols[idx], app);
    } else {
        // Member panel hidden: drop stale click targets.
        app.member_rows.clear();
        app.member_x = (0, 0);
    }

    let cursor = draw_input(f, input_row, app);
    draw_status(f, status_row, app);
    Some(cursor)
}

fn draw_sidebar(f: &mut Frame, area: Rect, app: &mut App) {
    let t = &app.theme;
    let block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(Style::default().fg(t.dim));
    let inner = block.inner(area);
    f.render_widget(block, area);

    // Screen rows of clickable buffer entries, for mouse hit-testing. The
    // Paragraph below doesn't wrap, so line index `i` lands on screen row
    // `inner.y + i`.
    let mut hits: Vec<(u16, usize, usize)> = Vec::new();
    let mut lines: Vec<RLine> = Vec::new();
    for (ni, net) in app.networks.iter().enumerate() {
        let sel_net = ni == app.active.net;
        let dot = net.conn.glyph();
        let dot_color = match net.conn {
            ConnState::Connected => t.good,
            ConnState::Connecting | ConnState::Reconnecting => t.warn,
            ConnState::Disconnected => t.dim,
            ConnState::Error => t.bad,
        };
        lines.push(RLine::from(vec![
            Span::styled(format!("{dot} "), Style::default().fg(dot_color)),
            Span::styled(
                net.cfg.name.clone(),
                Style::default().fg(if sel_net { t.accent } else { t.bright }).add_modifier(Modifier::BOLD),
            ),
        ]));
        // Status first, then pinned conversations, then the rest. Only the
        // display order changes: `bi` stays the real index for clicks.
        let mut order: Vec<usize> = (0..net.buffers.len()).collect();
        order.sort_by_key(|&bi| (bi != 0, !net.is_pinned(&net.buffers[bi].name)));
        for bi in order {
            let buf = &net.buffers[bi];
            let active = sel_net && bi == app.active.buf;
            let mut spans = Vec::new();
            let marker = if active { "▌" } else { " " };
            spans.push(Span::styled(marker, Style::default().fg(t.accent)));
            let name_style = if active {
                Style::default().fg(t.bright).add_modifier(Modifier::BOLD)
            } else if buf.mentions > 0 {
                Style::default().fg(t.bad)
            } else if buf.unread > 0 {
                Style::default().fg(t.bright)
            } else {
                Style::default().fg(t.dim)
            };
            let label = if bi == 0 { "status".to_string() } else { buf.name.clone() };
            // MONITOR presence for private conversations: online, away, offline.
            let lc = buf.name.to_lowercase();
            if buf.kind == BufferKind::Query && net.monitored.contains(&lc) {
                let (dot, color) = if !net.online_buddies.contains(&lc) {
                    ('○', t.dim)
                } else if net.away_nicks.contains(&lc) {
                    ('●', t.warn)
                } else {
                    ('●', t.good)
                };
                spans.push(Span::styled(format!(" {dot}"), Style::default().fg(color)));
            }
            if bi != 0 && net.is_pinned(&buf.name) {
                spans.push(Span::styled(" ^", Style::default().fg(t.accent)));
            }
            spans.push(Span::styled(format!(" {label}"), name_style));
            if bi != 0 && net.is_muted(&buf.name) {
                spans.push(Span::styled(" ~", Style::default().fg(t.dim)));
            }
            if buf.mentions > 0 {
                spans.push(Span::styled(
                    format!(" ({})", buf.mentions),
                    Style::default().fg(t.bad).add_modifier(Modifier::BOLD),
                ));
            } else if buf.unread > 0 {
                spans.push(Span::styled(format!(" ({})", buf.unread), Style::default().fg(t.dim)));
            }
            hits.push((inner.y + lines.len() as u16, ni, bi));
            lines.push(RLine::from(spans));
        }
        // Buddy presence (MONITOR), if any are configured.
        if !net.cfg.buddies.is_empty() {
            lines.push(RLine::from(Span::styled("  buddies", Style::default().fg(t.dim).add_modifier(Modifier::BOLD))));
            let mut buddies = net.cfg.buddies.clone();
            buddies.sort_by_key(|b| {
                let online = net.online_buddies.contains(&b.to_lowercase());
                (!online, b.to_lowercase())
            });
            for b in &buddies {
                let online = net.online_buddies.contains(&b.to_lowercase());
                let away = net.away_nicks.contains(&b.to_lowercase());
                let (dot, color) = match (online, away) {
                    (false, _) => ('○', t.dim),
                    (true, true) => ('●', t.warn),
                    (true, false) => ('●', t.good),
                };
                lines.push(RLine::from(vec![
                    Span::styled(format!("  {dot} "), Style::default().fg(color)),
                    Span::styled(b.clone(), Style::default().fg(if online { t.bright } else { t.dim })),
                ]));
            }
        }
        lines.push(RLine::from(""));
    }
    f.render_widget(Paragraph::new(lines), inner);
    // Only rows actually on screen are clickable (the Paragraph clips the rest).
    hits.retain(|&(y, _, _)| y < inner.y + inner.height);
    app.sidebar_rows = hits;
    app.sidebar_w = inner.width;
}

fn draw_chat(f: &mut Frame, area: Rect, app: &mut App) {
    // Drop last frame's click targets; they're repopulated below unless an
    // early return leaves the chat empty.
    app.chat_rows.clear();
    // Likewise last frame's clickable channel/URL spans and visible-animation list.
    app.chat_links.clear();
    app.visible_anims.clear();
    // Topic / header row + messages.
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(area);
    let header = parts[0];
    let body = parts[1];

    let ni = app.active.net;
    let bi = app.active.buf;
    if app.networks.get(ni).and_then(|n| n.buffers.get(bi)).is_none() {
        return;
    }

    let (title, topic, loading_history) = {
        let b = &app.networks[ni].buffers[bi];
        (b.name.clone(), b.topic.clone().unwrap_or_default(), b.history_loading)
    };
    let mut header_spans = vec![
        Span::styled(
            format!(" {title} "),
            Style::default().fg(app.theme.header_fg).bg(app.theme.accent).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    if loading_history {
        header_spans.push(Span::styled("⟳ history… ", Style::default().fg(app.theme.warn)));
    }
    header_spans.push(Span::styled(topic, Style::default().fg(app.theme.dim)));
    f.render_widget(Paragraph::new(RLine::from(header_spans)), header);

    let width = body.width as usize;
    let height = body.height as usize;
    if width == 0 || height == 0 {
        return;
    }

    let inline = app.inline_images;
    let unfurl = app.link_previews;
    let hide_join_part = app.hide_join_part;
    let dimmed = app.dimmed_nicks.clone();
    let ignored = app.ignored_nicks.clone();
    let (max_cols, img_max_rows) = app.image_size.max_cells();
    let img_cols = (body.width).min(max_cols).max(1);

    // First, ensure a fetch is in flight for any URL in this buffer. Whether
    // each turns out to be an image, a link card, or nothing is decided by its
    // Content-Type when the fetch resolves.
    if inline || unfurl {
        let urls: Vec<String> = app.networks[ni].buffers[bi]
            .lines
            .iter()
            .filter(|l| matches!(l.kind, LineKind::Message | LineKind::Self_))
            .flat_map(|l| extract_urls(&l.text))
            .collect();
        for u in &urls {
            app.images.ensure(u);
        }
        // Cards may carry an og:image thumbnail (a URL not present in the
        // message text); fetch those too.
        if inline {
            let thumbs: Vec<String> = urls
                .iter()
                .filter_map(|u| match app.images.map.get(u) {
                    Some(ImageState::Card { image: Some(img), .. }) => Some(img.clone()),
                    _ => None,
                })
                .collect();
            for t in &thumbs {
                app.images.ensure(t);
            }
        }
    }

    // Build the wrapped rows. Threaded replies are nested under their parent
    // message rather than shown in their own chronological position; lines
    // with a ready image reserve blank rows the image is later drawn over.
    let mut rows: Vec<RLine<'static>> = Vec::new();
    // (row_start, height_rows, width_cols, url)
    let mut placements: Vec<(usize, u16, u16, String)> = Vec::new();
    let mut sel_range: Option<(usize, usize)> = None;
    // (buffer row index, msgid) for selectable messages, converted to screen
    // coordinates after the viewport window is known.
    let mut row_msgids: Vec<(usize, String)> = Vec::new();
    {
        let buf = &app.networks[ni].buffers[bi];
        let lines = &buf.lines;

        // Index msgid -> position, then attach each reply to its parent. A
        // reply only nests if its parent appears *earlier* in the buffer,
        // which keeps the tree acyclic.
        let mut msgid_idx: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for (i, l) in lines.iter().enumerate() {
            if let Some(m) = &l.msgid {
                msgid_idx.insert(m.as_str(), i);
            }
        }
        let mut children: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
        let mut is_child = vec![false; lines.len()];
        for (i, l) in lines.iter().enumerate() {
            if let Some(pid) = &l.reply_to {
                if let Some(&pidx) = msgid_idx.get(pid.as_str()) {
                    // Replies to a hidden (ignored) message stand on their own
                    // instead of vanishing with it.
                    if pidx < i && !is_hidden(&lines[pidx], &ignored) {
                        children.entry(pidx).or_default().push(i);
                        is_child[i] = true;
                    }
                }
            }
        }

        let ctx = RenderCtx {
            lines,
            children: &children,
            reactions: &buf.reactions,
            selection: buf.selection.as_deref(),
            theme: &app.theme,
            width,
            img_cols,
            img_max_rows,
            inline,
            unfurl,
            images: &app.images,
            dimmed: &dimmed,
            ignored: &ignored,
            msgids: &msgid_idx,
            reply_context: &buf.reply_context,
        };
        let read_marker = buf.read_marker.as_deref();
        let mut marker_drawn = false;
        // The top-level line drawn just above, for grouping a run of
        // messages from one nick under a single nick label.
        let mut prev_top: Option<usize> = None;
        for i in 0..lines.len() {
            if is_child[i] || is_hidden(&lines[i], &ignored) {
                continue;
            }
            // Hide join/part/quit churn when /joins is off.
            if hide_join_part
                && matches!(lines[i].kind, LineKind::Join | LineKind::Part | LineKind::Quit)
            {
                continue;
            }
            // Read-marker: a "new messages" rule before the first line newer than
            // where we last read. ISO server-times sort lexically, so a string
            // compare is enough. Lines without a timestamp never trigger it.
            if !marker_drawn
                && let Some(rm) = read_marker
                && lines[i].ts_iso.as_deref().is_some_and(|ts| ts > rm)
            {
                rows.push(read_marker_row(width, ctx.theme));
                marker_drawn = true;
                prev_top = None;
            }
            let group = prev_top.filter(|&p| continues_run(&ctx, p, i)).map(|p| &lines[p]);
            push_message(&ctx, i, 0, group, &mut rows, &mut placements, &mut sel_range, &mut row_msgids);
            prev_top = Some(i);
        }
    }

    let total = rows.len();
    // Keep the selected message within the viewport.
    if let Some((s, e)) = sel_range {
        let buf = &mut app.networks[ni].buffers[bi];
        let mut scroll = buf.scroll.min(total.saturating_sub(1));
        let end = total.saturating_sub(scroll);
        let start = end.saturating_sub(height);
        if s < start {
            scroll = total.saturating_sub(s + height);
        } else if e > end {
            scroll = total.saturating_sub(e);
        }
        buf.scroll = scroll.min(total.saturating_sub(1));
    }
    let scroll = app.networks[ni].buffers[bi].scroll.min(total.saturating_sub(1));
    let end = total.saturating_sub(scroll);
    let start = end.saturating_sub(height);
    let visible: Vec<RLine> = rows[start..end].to_vec();

    // Record clickable channel/URL spans in the visible rows for mouse hit-testing.
    // We scan the already-laid-out rows (gutter + body) so column offsets include
    // the timestamp/nick prefix without re-deriving it.
    let chantypes = {
        let ct = &app.networks[ni].isupport.chantypes;
        if ct.is_empty() { "#&".to_string() } else { ct.clone() }
    };
    for (vi, rline) in visible.iter().enumerate() {
        let y = body.y + vi as u16;
        let text: String = rline.spans.iter().map(|s| s.content.as_ref()).collect();
        scan_row_links(&text, body.x, y, &chantypes, &mut app.chat_links);
    }

    f.render_widget(Paragraph::new(visible), body);

    // Record where each selectable message landed on screen, for mouse clicks.
    app.chat_x = (body.x, body.x + body.width);
    app.chat_rows = row_msgids
        .into_iter()
        .filter(|&(ri, _)| ri >= start && ri < end)
        .map(|(ri, mid)| (body.y + (ri - start) as u16, mid))
        .collect();

    // Reaching the top of the scrollback while there's likely more on the server
    // asks the main loop to fetch an older CHATHISTORY page. Gated on the user
    // actually having scrolled up (scroll > 0) so short buffers don't auto-page.
    if start == 0 && scroll > 0 {
        let buf = &mut app.networks[ni].buffers[bi];
        if buf.history_loaded && !buf.history_loading && !buf.history_exhausted {
            buf.request_older = true;
        }
    }

    // Draw any images whose reserved rows are within the visible window.
    for (rstart, h, cols, url) in placements {
        let rend = rstart + h as usize;
        if rend <= start || rstart >= end {
            continue;
        }
        // Only draw images that fit entirely. A clipped rect makes `Fit` shrink
        // the whole image into it and re-encode it on every scroll step (a
        // full PNG re-sent per wheel notch on iTerm2). Images taller than the
        // chat pane can never fit, so those still render clipped.
        let fits_pane = (h as usize) <= end - start;
        if fits_pane && (rstart < start || rend > end) {
            continue;
        }
        let vis_top = rstart.max(start);
        let vis_bot = rend.min(end);
        let y = body.y + (vis_top - start) as u16;
        let height = (vis_bot - vis_top) as u16;
        // Indent the image to sit under the message body (matching the card
        // text indent), rather than flush-left or centered.
        let indent = IMAGE_INDENT.min(body.width.saturating_sub(1));
        let w = cols.min(body.width.saturating_sub(indent));
        let rect = Rect { x: body.x + indent, y, width: w, height };
        draw_image(f, rect, &url, app);
    }
}

/// Draw the decoded image for `url` into `rect`, whatever its kind; a no-op
/// while it's still loading or isn't an image.
fn draw_image(f: &mut Frame, rect: Rect, url: &str, app: &mut App) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    // Animated images render like stills but through the current frame's
    // protocol; note them as visible so the frame clock advances/redraws them.
    if matches!(app.images.map.get(url), Some(ImageState::Anim { .. })) {
        app.visible_anims.push(url.to_string());
    }
    let tmux = app.images.tmux;
    let widget = StatefulImage::default().resize(Resize::Fit(None));
    match app.images.map.get_mut(url) {
        Some(ImageState::Ready { proto, .. }) => {
            f.render_stateful_widget(widget, rect, proto);
        }
        Some(ImageState::Anim { frames, idx, .. }) => {
            if let Some(proto) = frames.get_mut(*idx) {
                f.render_stateful_widget(widget, rect, proto);
            }
        }
        Some(ImageState::Native { b64, len, escape, .. }) => {
            // Built once per size: the escape is the whole GIF, and an
            // unchanged cell symbol is never re-sent (see crate::draw), so
            // iTerm2 receives it once and plays it on its own.
            let size = (rect.width, rect.height);
            if escape.as_ref().is_none_or(|(s, _)| *s != size) {
                let seq = crate::images::iterm2_escape(b64, *len, size.0, size.1, tmux);
                *escape = Some((size, seq));
            }
            if let Some((_, seq)) = escape {
                place_escape(f.buffer_mut(), rect, seq);
            }
        }
        _ => {}
    }
}

/// Put a self-drawing image escape in the top-left cell of `rect` and mark the
/// rest of the area skipped, the way ratatui-image places its own: the
/// terminal paints the image there, and ratatui leaves those cells alone.
fn place_escape(buf: &mut ratatui::buffer::Buffer, rect: Rect, seq: &str) {
    let rect = rect.intersection(buf.area);
    for y in rect.top()..rect.bottom() {
        for x in rect.left()..rect.right() {
            let cell = &mut buf[(x, y)];
            if (x, y) == (rect.x, rect.y) {
                cell.set_symbol(seq);
            } else {
                cell.set_skip(true);
            }
        }
    }
}

/// The dim `↪ nick: text` (or "earlier message") row above an orphan reply,
/// cut to one line.
fn orphan_reply_header(orig: Option<&Line>, width: usize, t: &Theme) -> RLine<'static> {
    let indent = "      ";
    let (who, text) = match orig {
        Some(o) => (format!("{}: ", o.from), o.text.clone()),
        None => (String::new(), "reply to an earlier message — /original".to_string()),
    };
    let room = width.saturating_sub(indent.width() + 2 + who.width());
    let mut shown = String::new();
    for ch in text.chars() {
        if shown.width() + ch.to_string().width() > room.saturating_sub(1) {
            shown.push('…');
            break;
        }
        shown.push(ch);
    }
    let dim = Style::default().fg(t.dim);
    let mut spans = vec![Span::styled(format!("{indent}↪ "), dim)];
    if let Some(o) = orig {
        spans.push(Span::styled(who, Style::default().fg(t.nick(&o.from))));
    }
    spans.push(Span::styled(shown, dim.add_modifier(Modifier::ITALIC)));
    RLine::from(spans)
}

/// A full-width "── new messages ──" rule marking the read boundary.
fn read_marker_row(width: usize, t: &Theme) -> RLine<'static> {
    let label = " new messages ";
    let cols = width.max(label.chars().count());
    let dashes = cols - label.chars().count();
    let left = 3.min(dashes);
    let right = dashes - left;
    let text = format!("{}{}{}", "─".repeat(left), label, "─".repeat(right));
    RLine::from(Span::styled(text, Style::default().fg(t.accent)))
}

/// Shared context for the recursive message renderer.
struct RenderCtx<'a> {
    lines: &'a [Line],
    /// parent line index -> child (reply) line indices, in chronological order.
    children: &'a std::collections::HashMap<usize, Vec<usize>>,
    /// msgid -> reactions (emoji, nicks), rendered as a badge under the message.
    reactions: &'a std::collections::HashMap<String, Vec<(String, Vec<String>)>>,
    /// msgid of the currently selected message, if any.
    selection: Option<&'a str>,
    theme: &'a Theme,
    width: usize,
    img_cols: u16,
    img_max_rows: u16,
    inline: bool,
    unfurl: bool,
    images: &'a crate::images::Images,
    /// Nicks whose lines render dimmed (soft ignore via `/dim`).
    dimmed: &'a [String],
    /// Nicks whose messages are hidden (`/ignore`).
    ignored: &'a [String],
    /// msgid -> line index, to spot replies whose original isn't loaded.
    msgids: &'a std::collections::HashMap<&'a str, usize>,
    /// Originals fetched with `/original`, by msgid.
    reply_context: &'a std::collections::HashMap<String, Line>,
}

/// Whether line `i` continues a run started by the line drawn just above it
/// (`prev`): same sender and kind, within the same hour, with nothing drawn
/// between them — no reply thread under `prev`, no "reply to an earlier
/// message" header over `i`.
fn continues_run(ctx: &RenderCtx, prev: usize, i: usize) -> bool {
    let (a, b) = (&ctx.lines[prev], &ctx.lines[i]);
    let same_hour = match (&a.ts_iso, &b.ts_iso) {
        // `YYYY-MM-DDTHH`
        (Some(x), Some(y)) => x.get(..13) == y.get(..13),
        _ => true,
    };
    let thread_below_prev = ctx
        .children
        .get(&prev)
        .is_some_and(|kids| kids.iter().any(|&k| !is_hidden(&ctx.lines[k], ctx.ignored)));
    let orphan_reply = b.reply_to.as_deref().is_some_and(|pid| !ctx.msgids.contains_key(pid));
    matches!(b.kind, LineKind::Message | LineKind::Self_)
        && a.kind == b.kind
        && a.from.eq_ignore_ascii_case(&b.from)
        && same_hour
        && !thread_below_prev
        && !orphan_reply
}

/// A message from an ignored nick: kept in the buffer, not drawn.
fn is_hidden(line: &Line, ignored: &[String]) -> bool {
    matches!(line.kind, LineKind::Message | LineKind::Action)
        && ignored.iter().any(|n| n.eq_ignore_ascii_case(&line.from))
}

/// Render one message and, recursively, its threaded replies nested beneath it.
fn push_message(
    ctx: &RenderCtx,
    idx: usize,
    depth: usize,
    // The line this one continues a run of (see `continues_run`), if any.
    group: Option<&Line>,
    rows: &mut Vec<RLine<'static>>,
    placements: &mut Vec<(usize, u16, u16, String)>,
    sel_range: &mut Option<(usize, usize)>,
    row_msgids: &mut Vec<(usize, String)>,
) {
    let t = ctx.theme;
    let line = &ctx.lines[idx];
    let is_selected = ctx.selection.is_some() && line.msgid.as_deref() == ctx.selection;
    let row_start = rows.len();
    let mut these = if depth == 0 {
        render_line(line, group, ctx.width, t)
    } else {
        render_reply_child(line, depth, ctx.width, t)
    };
    // A reply whose original isn't in the scrollback: quote it if `/original`
    // fetched it, else say how to.
    if depth == 0
        && let Some(pid) = line.reply_to.as_deref()
        && !ctx.msgids.contains_key(pid)
    {
        these.insert(0, orphan_reply_header(ctx.reply_context.get(pid), ctx.width, t));
    }
    // Soft-ignore: recolor a dimmed nick's whole line to the muted tone and
    // drop the bold, so it stays legible but recedes (set with `/dim`).
    if ctx.dimmed.iter().any(|n| n.eq_ignore_ascii_case(&line.from)) {
        for rl in &mut these {
            for sp in &mut rl.spans {
                sp.style = sp.style.fg(t.dim).remove_modifier(Modifier::BOLD);
            }
        }
    }
    if is_selected {
        // Highlight the whole message — reverse-video on adaptive themes, a
        // background bar otherwise.
        for rl in &mut these {
            for sp in &mut rl.spans {
                sp.style = if t.sel_reverse {
                    sp.style.add_modifier(Modifier::REVERSED)
                } else {
                    sp.style.bg(t.sel_bg)
                };
            }
        }
        *sel_range = Some((row_start, row_start + these.len()));
    }
    rows.extend(these);

    // Inline images / link cards for this message's URLs.
    if (ctx.inline || ctx.unfurl) && matches!(line.kind, LineKind::Message | LineKind::Self_) {
        for url in extract_urls(&line.text) {
            match ctx.images.map.get(&url) {
                Some(
                    ImageState::Ready { w, h, .. }
                    | ImageState::Anim { w, h, .. }
                    | ImageState::Native { w, h, .. },
                ) if ctx.inline =>
                {
                    let r = ctx.images.rows_for(*w, *h, ctx.img_cols, ctx.img_max_rows);
                    let s = rows.len();
                    for _ in 0..r {
                        rows.push(RLine::from(""));
                    }
                    placements.push((s, r, ctx.img_cols, url));
                }
                Some(ImageState::Card { title, desc, host, image }) if ctx.unfurl => {
                    rows.extend(render_card(title, desc, host, ctx.width, t));
                    if ctx.inline {
                        if let Some(img) = image {
                            if let Some(ImageState::Ready { w, h, .. }) = ctx.images.map.get(img) {
                                // A card thumbnail: narrow and height-capped, so a
                                // link preview never balloons to a full image.
                                let cols = CARD_THUMB_COLS.min(ctx.img_cols);
                                let r = ctx
                                    .images
                                    .rows_for(*w, *h, cols, CARD_THUMB_MAX_ROWS);
                                let s = rows.len();
                                for _ in 0..r {
                                    rows.push(RLine::from(""));
                                }
                                placements.push((s, r, cols, img.clone()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Reaction badges on a small line just below the message.
    if let Some(msgid) = &line.msgid {
        if let Some(rx) = ctx.reactions.get(msgid) {
            if !rx.is_empty() {
                let indent = 8 + depth * 2;
                let mut spans = vec![Span::raw(" ".repeat(indent))];
                for (emoji, nicks) in rx {
                    spans.push(Span::styled(
                        format!("{emoji} {}", nicks.len()),
                        Style::default().fg(t.badge_fg),
                    ));
                    spans.push(Span::raw("   "));
                }
                rows.push(RLine::from(spans));
            }
        }
    }

    // Map this message's own rows (text + image + reaction badge, before any
    // nested replies) to its msgid, so a mouse click on them selects it.
    if let Some(mid) = &line.msgid {
        for r in row_start..rows.len() {
            row_msgids.push((r, mid.clone()));
        }
    }

    // Nested replies (depth-capped as a guard against pathological chains).
    if depth < 8 {
        if let Some(kids) = ctx.children.get(&idx) {
            for &k in kids.iter().filter(|&&k| !is_hidden(&ctx.lines[k], ctx.ignored)) {
                push_message(ctx, k, depth + 1, None, rows, placements, sel_range, row_msgids);
            }
        }
    }
}

/// Render a threaded reply as a nested `↳ author: text` line under its parent.
fn render_reply_child(line: &Line, depth: usize, width: usize, t: &Theme) -> Vec<RLine<'static>> {
    let indent = 6 + depth.saturating_sub(1) * 2;
    let author = line.from.clone();
    let arrow = "↳ ";
    let head = format!("{author}: ");
    let prefix_len = indent + arrow.width() + head.width();
    let avail = width.saturating_sub(prefix_len).max(8);
    let mut style = Style::default().fg(t.text);
    if line.highlight {
        style = mention_style(style, t);
    }
    let wrapped = wrap_ranges(&line.text, avail);
    let cont = " ".repeat(prefix_len);
    let mut out = Vec::new();
    for (i, &seg) in wrapped.iter().enumerate() {
        let mut spans = if i == 0 {
            vec![
                Span::raw(" ".repeat(indent)),
                Span::styled(arrow.to_string(), Style::default().fg(t.dim)),
                Span::styled(head.clone(), Style::default().fg(t.nick(&author)).add_modifier(Modifier::BOLD)),
            ]
        } else {
            vec![Span::raw(cont.clone())]
        };
        push_styled(&line.text, seg, &line.fmt, style, &mut spans);
        out.push(RLine::from(spans));
    }
    if out.is_empty() {
        out.push(RLine::from(vec![
            Span::raw(" ".repeat(indent)),
            Span::styled(arrow.to_string(), Style::default().fg(t.dim)),
            Span::styled(head, Style::default().fg(t.nick(&author)).add_modifier(Modifier::BOLD)),
        ]));
    }
    out
}

/// Apply the mention highlight: reverse-video on adaptive themes, a tinted
/// background otherwise.
fn mention_style(style: Style, t: &Theme) -> Style {
    if t.mention_reverse {
        style.add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        style.bg(t.mention_bg).add_modifier(Modifier::BOLD)
    }
}

/// Format one buffer line into one or more wrapped terminal rows.
/// `group` is the line just above when this one continues its sender's run:
/// the nick is then left blank (same width, so the text stays aligned), and
/// so is the time unless the minute changed.
fn render_line(line: &Line, group: Option<&Line>, width: usize, t: &Theme) -> Vec<RLine<'static>> {
    let time = if line.time.is_empty() || group.is_some_and(|g| g.time == line.time) {
        "     ".to_string()
    } else {
        line.time.clone()
    };
    let blank_nick = " ".repeat(line.from.width());
    let shown_nick = if group.is_some() { &blank_nick } else { &line.from };
    // Build the gutter spans and the plain prefix used for wrap math.
    let (gutter, prefix_len, text_style): (Vec<Span<'static>>, usize, Style) = match line.kind {
        LineKind::Message => {
            let nick = &line.from;
            let g = vec![
                Span::styled(format!("{time} "), Style::default().fg(t.dim)),
                Span::styled(format!("{shown_nick} "), Style::default().fg(t.nick(nick)).add_modifier(Modifier::BOLD)),
            ];
            (g, time.width() + 1 + nick.width() + 1, Style::default().fg(t.text))
        }
        LineKind::Self_ => {
            let nick = &line.from;
            let g = vec![
                Span::styled(format!("{time} "), Style::default().fg(t.dim)),
                Span::styled(format!("{shown_nick} "), Style::default().fg(t.accent).add_modifier(Modifier::BOLD)),
            ];
            (g, time.width() + 1 + nick.width() + 1, Style::default().fg(t.bright))
        }
        LineKind::Action => {
            let nick = &line.from;
            let g = vec![
                Span::styled(format!("{time} "), Style::default().fg(t.dim)),
                Span::styled(format!("* {nick} "), Style::default().fg(t.special)),
            ];
            (g, time.width() + 1 + 2 + nick.width() + 1, Style::default().fg(t.special))
        }
        LineKind::Notice => {
            let from = &line.from;
            let g = vec![
                Span::styled(format!("{time} "), Style::default().fg(t.dim)),
                Span::styled(format!("-{from}- "), Style::default().fg(t.warn)),
            ];
            (g, time.width() + 1 + from.width() + 3, Style::default().fg(t.warn))
        }
        LineKind::Join => simple_system(&time, "→", t.good, t.dim),
        LineKind::Part => simple_system(&time, "←", t.part, t.dim),
        LineKind::Quit => simple_system(&time, "⤫", t.dim, t.dim),
        LineKind::System => simple_system(&time, "·", t.dim, t.dim),
    };

    let avail = width.saturating_sub(prefix_len).max(8);
    let wrapped = wrap_ranges(&line.text, avail);
    let mut out = Vec::new();
    let pad = " ".repeat(prefix_len);
    let mut style = text_style;
    if line.highlight {
        style = mention_style(style, t);
    }
    for (i, &seg) in wrapped.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = if i == 0 {
            gutter.clone()
        } else {
            vec![Span::raw(pad.clone())]
        };
        push_styled(&line.text, seg, &line.fmt, style, &mut spans);
        out.push(RLine::from(spans));
    }
    if out.is_empty() {
        out.push(RLine::from(gutter));
    }
    out
}

/// Render an unfurled link card as a small accent-barred block: title (bold),
/// wrapped description (dim), and host (faint).
fn render_card(title: &str, desc: &str, host: &str, width: usize, t: &Theme) -> Vec<RLine<'static>> {
    let bar = Span::styled("▏", Style::default().fg(t.accent));
    let indent = 8usize; // align roughly under the message body
    let pad = " ".repeat(indent);
    let avail = width.saturating_sub(indent + 2).max(8);
    let mut out: Vec<RLine> = Vec::new();

    let mut push = |spans: Vec<Span<'static>>| {
        let mut row = vec![Span::raw(pad.clone()), bar.clone(), Span::raw(" ")];
        row.extend(spans);
        out.push(RLine::from(row));
    };

    if !title.is_empty() {
        for (i, seg) in wrap_text(title, avail).into_iter().enumerate().take(2) {
            let style = if i == 0 {
                Style::default().fg(t.bright).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.bright)
            };
            push(vec![Span::styled(seg, style)]);
        }
    }
    if !desc.is_empty() {
        for seg in wrap_text(desc, avail).into_iter().take(3) {
            push(vec![Span::styled(seg, Style::default().fg(t.card_desc))]);
        }
    }
    if !host.is_empty() {
        push(vec![Span::styled(host.to_string(), Style::default().fg(t.dim).add_modifier(Modifier::ITALIC))]);
    }
    out
}

fn simple_system(time: &str, glyph: &str, color: Color, dim: Color) -> (Vec<Span<'static>>, usize, Style) {
    let g = vec![
        Span::styled(format!("{time} "), Style::default().fg(dim)),
        Span::styled(format!("{glyph} "), Style::default().fg(color)),
    ];
    (g, time.width() + 1 + glyph.width() + 1, Style::default().fg(color))
}

/// Greedy word-wrap by display width, splitting over-long words.
fn wrap_text(text: &str, width: usize) -> Vec<String> {
    wrap_ranges(text, width).into_iter().map(|(s, e)| text[s..e].to_string()).collect()
}

/// [`wrap_text`] as byte ranges into `text`. Every wrapped row is a contiguous
/// slice of the original (the space at each break is simply left out), which
/// is what lets formatting runs be mapped onto the rows.
fn wrap_ranges(text: &str, width: usize) -> Vec<(usize, usize)> {
    if width == 0 {
        return vec![(0, text.len())];
    }
    let mut lines = Vec::new();
    // The row being filled is `text[start..end]`; empty while `start == end`.
    let (mut start, mut end) = (0, 0);
    let mut cur_w = 0;
    let mut pos = 0;
    for word in text.split(' ') {
        let (ws, we) = (pos, pos + word.len());
        pos = we + 1;
        let ww = word.width();
        if ww > width {
            // Flush current, then hard-split the long word.
            if end > start {
                lines.push((start, end));
            }
            let mut cs = ws;
            let mut cw = 0;
            for (i, ch) in word.char_indices() {
                let chw = ch.to_string().width();
                if cw + chw > width {
                    lines.push((cs, ws + i));
                    cs = ws + i;
                    cw = 0;
                }
                cw += chw;
            }
            start = cs;
            end = we;
            cur_w = cw;
            continue;
        }
        let empty = end == start;
        let add = if empty { ww } else { ww + 1 };
        if cur_w + add > width {
            lines.push((start, end));
            start = ws;
            end = we;
            cur_w = ww;
        } else {
            if empty {
                start = ws;
            } else {
                cur_w += 1;
            }
            end = we;
            cur_w += ww;
        }
    }
    lines.push((start, end));
    lines
}

/// Push `text[s..e]` as spans in `base` style, split wherever the line's mIRC
/// formatting changes.
fn push_styled(text: &str, (s, e): (usize, usize), fmt: &[(usize, Fmt)], base: Style, out: &mut Vec<Span<'static>>) {
    if fmt.is_empty() || s == e {
        out.push(Span::styled(text[s..e].to_string(), base));
        return;
    }
    // Runs before `i` start at or before `s`; the last of them is in effect.
    let mut i = fmt.partition_point(|(o, _)| *o <= s);
    let mut cur = if i > 0 { fmt[i - 1].1 } else { Fmt::default() };
    let mut at = s;
    while at < e {
        let next = fmt.get(i).map_or(e, |(o, _)| (*o).min(e));
        if next > at {
            out.push(Span::styled(text[at..next].to_string(), cur.apply(base)));
            at = next;
        }
        if let Some((o, f)) = fmt.get(i)
            && *o <= at
        {
            cur = *f;
            i += 1;
        }
    }
}

/// Find clickable `#channel` and `http(s)://` tokens in an already-laid-out chat
/// row (gutter included), pushing their screen-column spans for mouse hit-testing.
/// Word boundaries are single spaces and neither a channel nor a URL contains one,
/// so each is captured whole on its row. Offsets are display widths so wide glyphs
/// line up with the cursor.
fn scan_row_links(
    text: &str,
    base_x: u16,
    y: u16,
    chantypes: &str,
    out: &mut Vec<(u16, u16, u16, ClickLink)>,
) {
    let mut col = base_x as usize;
    for part in text.split(' ') {
        let w = part.width();
        if let Some(link) = classify_token(part, chantypes) {
            let start = col.min(u16::MAX as usize) as u16;
            let end = (col + w).min(u16::MAX as usize) as u16;
            out.push((y, start, end, link));
        }
        col += w + 1; // account for the space the split consumed
    }
}

/// Classify a whitespace-delimited token as a joinable channel, an openable URL,
/// or nothing. Trailing sentence punctuation is trimmed from the target so a
/// `#chan.` or `url)` still resolves cleanly.
fn classify_token(tok: &str, chantypes: &str) -> Option<ClickLink> {
    let trimmed = tok.trim_end_matches(['.', ',', ')', '!', '?', ';', ':', '\'']);
    if trimmed.chars().count() < 2 {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Some(ClickLink::Url(trimmed.to_string()));
    }
    let first = trimmed.chars().next()?;
    if chantypes.contains(first) {
        return Some(ClickLink::Channel(trimmed.to_string()));
    }
    None
}

fn draw_members(f: &mut Frame, area: Rect, app: &mut App) {
    // Repopulated below; cleared up-front so an early return (no members) can't
    // leave stale click targets on screen.
    app.member_rows.clear();
    let t = &app.theme;
    let block = Block::default()
        .borders(Borders::LEFT)
        .border_style(Style::default().fg(t.dim));
    let inner = block.inner(area);
    app.member_x = (inner.x, inner.x + inner.width);
    f.render_widget(block, area);

    let Some(net) = app.active_net() else { return };
    let Some(buf) = app.active_buffer() else { return };
    let key = buf.name.to_lowercase();
    let Some(members) = net.members.get(&key) else { return };

    let mut sorted = members.clone();
    sorted.sort_by(|a, b| {
        let pa = prefix_rank(&a.prefixes);
        let pb = prefix_rank(&b.prefixes);
        pa.cmp(&pb).then_with(|| a.nick.to_lowercase().cmp(&b.nick.to_lowercase()))
    });

    // draft/metadata-2 avatars, fetched only with inline images on (like
    // link previews, fetching reveals our IP to the host) and drawn only with
    // a real graphics protocol: a 2x1-cell picture is about square.
    let show_avatars = app.inline_images && app.images.graphics_protocol();
    let avatar_of = |nick: &str| -> Option<String> {
        net.profile(nick, "avatar")
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(avatar_url)
    };
    let wanted: Vec<String> = if show_avatars {
        sorted.iter().filter_map(|m| avatar_of(&m.nick)).collect()
    } else {
        Vec::new()
    };
    // Reserve the avatar column for everyone once any avatar is ready, so
    // nicks stay aligned.
    let slot = wanted.iter().any(|u| app.images.is_ready(u));
    // (screen row, avatar URL) to draw once the text is down.
    let mut avatars: Vec<(u16, String)> = Vec::new();

    // Clickable rows, recorded for mouse hit-testing (the Paragraph doesn't
    // wrap, so line index `i` lands on screen row `inner.y + i`).
    let mut hits: Vec<(u16, String)> = Vec::new();
    let mut lines: Vec<RLine> = Vec::new();
    lines.push(RLine::from(Span::styled(
        format!("{} members", sorted.len()),
        Style::default().fg(t.dim).add_modifier(Modifier::BOLD),
    )));
    for m in &sorted {
        let prefix = m.prefixes.chars().next().unwrap_or(' ');
        let pcolor = match prefix {
            '~' | '&' | '@' => t.bad,
            '%' => t.warn,
            '+' => t.good,
            _ => t.dim,
        };
        let y = inner.y + lines.len() as u16;
        if y < inner.y + inner.height {
            hits.push((y, m.nick.clone()));
        }
        // away-notify: dim the whole row for members marked gone.
        let nick_style = if m.is_away {
            Style::default().fg(t.dim).add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(t.nick(&m.nick))
        };
        let mut row = vec![Span::styled(prefix.to_string(), Style::default().fg(pcolor))];
        if slot {
            row.push(Span::raw("   "));
            if let Some(url) = avatar_of(&m.nick)
                && y < inner.y + inner.height
            {
                avatars.push((y, url));
            }
        }
        row.push(Span::styled(m.nick.clone(), nick_style));
        // IRCv3 bot-mode badge (learned from the channel WHO).
        if m.is_bot {
            row.push(Span::styled(" 🤖", Style::default().fg(t.dim)));
        }
        lines.push(RLine::from(row));
        // draft/metadata-2 profile: display name and pronouns on a dim second
        // row, each only when it adds something beyond the nick.
        if let Some(sub) = member_subtitle(net, &m.nick, inner.width as usize) {
            let y = inner.y + lines.len() as u16;
            if y < inner.y + inner.height {
                hits.push((y, m.nick.clone()));
            }
            lines.push(RLine::from(Span::styled(sub, Style::default().fg(t.dim).add_modifier(Modifier::ITALIC))));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
    app.member_rows = hits;
    for url in &wanted {
        app.images.ensure(url);
    }
    for (y, url) in avatars {
        let rect = Rect { x: inner.x + 1, y, width: 2.min(inner.width.saturating_sub(1)), height: 1 };
        draw_image(f, rect, &url, app);
    }
}

/// An avatar URL ready to fetch: the IRCv3 registry lets it carry a `{size}`
/// placeholder for the wanted pixel size. Ours is a 2x1-cell square (about
/// 28x30 px on a 2x display); ask for a little more so it stays crisp.
fn avatar_url(raw: &str) -> String {
    raw.replace("{size}", "64")
}

/// ` display name · pronouns`, cut to `width` columns, or `None` when the
/// member published neither (or only their nick).
fn member_subtitle(net: &Network, nick: &str, width: usize) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    let parts: Vec<&str> = ["display-name", "pronouns"]
        .iter()
        .filter_map(|k| net.profile(nick, k))
        .map(str::trim)
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case(nick) && seen.insert(v.to_lowercase()))
        .collect();
    if parts.is_empty() {
        return None;
    }
    let full = format!(" {}", parts.join(" · "));
    if full.width() <= width {
        return Some(full);
    }
    let mut out = String::new();
    for ch in full.chars() {
        if out.width() + ch.to_string().width() + 1 > width {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    Some(out)
}

fn prefix_rank(prefixes: &str) -> u8 {
    match prefixes.chars().next() {
        Some('~') => 0,
        Some('&') => 1,
        Some('@') => 2,
        Some('%') => 3,
        Some('+') => 4,
        _ => 5,
    }
}

fn draw_input(f: &mut Frame, area: Rect, app: &App) -> (u16, u16) {
    let t = &app.theme;
    let target = app.active_target().unwrap_or_default();
    // The author the current action targets: the selected message, or the most
    // recent one with a msgid.
    let who = app.active_buffer().and_then(|b| {
        b.selected_from().map(str::to_string).or_else(|| {
            b.lines.iter().rev().find(|l| l.msgid.is_some()).map(|l| l.from.clone())
        })
    });
    let (prompt, color) = if app.react_mode {
        let label = match &who {
            Some(w) => format!("[react → {w}] "),
            None => format!("[react {target}] "),
        };
        (label, t.warn)
    } else if let Some(from) = app.active_buffer().and_then(|b| b.selected_from()) {
        // A message is selected: the prompt shows the reply target.
        (format!("[{target} → {from}] "), t.special)
    } else {
        (format!("[{target}] "), t.accent)
    };
    // A persistent upload indicator (survives keystrokes, unlike status_msg).
    let badge = if app.uploading {
        Some(Span::styled("⋯up ", Style::default().fg(t.warn).add_modifier(Modifier::BOLD)))
    } else {
        None
    };
    let badge_w = badge.as_ref().map(|s| s.width()).unwrap_or(0);
    let prompt_w = prompt.width();
    let mut spans = Vec::new();
    if let Some(b) = badge {
        spans.push(b);
    }
    spans.push(Span::styled(prompt, Style::default().fg(color)));
    // The input itself: formatting codes show as one-cell markers with the
    // text after them drawn as it will be sent, and misspelled words are
    // underlined in the "bad" color.
    let misspelled = app.misspelled_ranges();
    for seg in format::segments(&app.input) {
        if seg.code {
            let shown: String = app.input[seg.range].chars().map(format::marker).collect();
            spans.push(Span::styled(shown, Style::default().fg(t.dim).add_modifier(Modifier::REVERSED)));
            continue;
        }
        let base = seg.fmt.apply(Style::default());
        let mut at = seg.range.start;
        for &(s, e) in &misspelled {
            let (s, e) = (s.max(at), e.min(seg.range.end));
            if s >= e {
                continue;
            }
            if s > at {
                spans.push(Span::styled(app.input[at..s].to_string(), base));
            }
            spans.push(Span::styled(
                app.input[s..e].to_string(),
                base.fg(t.bad).add_modifier(Modifier::UNDERLINED),
            ));
            at = e;
        }
        if at < seg.range.end {
            spans.push(Span::styled(app.input[at..seg.range.end].to_string(), base));
        }
    }
    // Dim ghost-text completion shown after the cursor (cursor is at the end
    // whenever a ghost exists, so it trails the input).
    if let Some(ghost) = app.ghost_suggestion() {
        spans.push(Span::styled(ghost, Style::default().fg(t.dim)));
    }
    f.render_widget(Paragraph::new(RLine::from(spans)), area);
    // Cursor position: badge + prompt width + display width of input up to cursor.
    let before = &app.input[..app.cursor.min(app.input.len())];
    // A formatting code occupies the one cell its marker is drawn in.
    let before_w: usize = before
        .split(format::is_code)
        .map(UnicodeWidthStr::width)
        .sum::<usize>()
        + before.matches(format::is_code).count();
    let cx = area.x + (badge_w + prompt_w + before_w) as u16;
    let pos = (cx.min(area.x + area.width.saturating_sub(1)), area.y);
    f.set_cursor_position(pos);
    pos
}

fn draw_status(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let mut spans = Vec::new();
    if let Some(buf) = app.active_buffer() {
        if !buf.typing.is_empty() {
            let txt = if buf.typing.len() == 1 {
                format!(" {} is typing… ", buf.typing[0].0)
            } else {
                format!(" {} are typing… ", buf.typing.len())
            };
            spans.push(Span::styled(txt, Style::default().fg(t.warn)));
        }
    }
    if let Some(msg) = &app.status_msg {
        spans.push(Span::styled(format!(" {msg} "), Style::default().fg(t.header_fg).bg(t.warn)));
    }
    if spans.is_empty() {
        // A selected (or react-target) message gets an action hint in place of
        // the generic help line — the workflow isn't obvious when you've just
        // clicked a message with the mouse rather than used alt+↑↓.
        if app.react_mode {
            spans.push(Span::styled(
                " react: insert an emoji, then Enter · Esc cancel ",
                Style::default().fg(t.special).add_modifier(Modifier::BOLD),
            ));
        } else if app.active_buffer().is_some_and(|b| b.selection.is_some()) {
            spans.push(Span::styled(
                " message selected — type to reply · alt+R react · Esc cancel ",
                Style::default().fg(t.special).add_modifier(Modifier::BOLD),
            ));
        } else {
            let net = app.active_net().map(|n| n.cfg.name.as_str()).unwrap_or("-");
            let nick = app.active_net().map(|n| n.nick.as_str()).unwrap_or("-");
            let attach = if app.has_upload_target() { " · 📎 /upload" } else { "" };
            let spell = if app.active_lang().is_some() { " · alt+S fix" } else { "" };
            spans.push(Span::styled(
                format!(" irkt · {net} · {nick}  —  ^N/^P switch · alt+↑↓ select · alt+R react{attach}{spell} · Tab complete · ^C quit"),
                Style::default().fg(t.dim),
            ));
        }
    }
    f.render_widget(
        Paragraph::new(RLine::from(spans)).style(Style::default().bg(t.statusbar_bg)),
        area,
    );
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use crate::app::App;
    use crate::config::{AppConfig, NetworkConfig};
    use crate::images::Images;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui_image::picker::Picker;
    use tokio::sync::mpsc;

    fn net_cfg() -> NetworkConfig {
        NetworkConfig {
            name: "libera".into(), nickname: "me".into(), username: None, realname: None,
            server: "s".into(), port: 6697, use_tls: true, nick_password: None,
            sasl_username: None, sasl_password: None, client_cert_path: None, client_cert_pass: None,
            channels: vec![], buddies: vec![], autoconnect: true, profile: Default::default(),
        }
    }

    fn buffer_to_string(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let area = *buf.area();
        let mut out = String::new();
        for y in 0..area.height {
            for x in 0..area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_reply_quote() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));

        // A channel buffer with a parent message and a threaded reply to it.
        let net = &mut app.networks[0];
        let bi = net.ensure_buffer("#chan", BufferKind::Channel);
        net.buffers[bi].push(Line {
            time: "12:00".into(), kind: LineKind::Message, from: "alice".into(),
            text: "are we still meeting at 3pm today?".into(),
            msgid: Some("p1".into()), highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
        });
        net.buffers[bi].push(Line {
            time: "12:01".into(), kind: LineKind::Message, from: "bob".into(),
            text: "yes, see you then".into(),
            msgid: Some("m2".into()), highlight: false, reply_to: Some("p1".into()), ts_iso: None, fmt: Vec::new(),
        });
        // Two people react to bob's reply with a heart, one with thumbs up.
        net.buffers[bi].add_reaction("m2".into(), "♥".into(), "carol".into(), None);
        net.buffers[bi].add_reaction("m2".into(), "♥".into(), "dave".into(), None);
        net.buffers[bi].add_reaction("m2".into(), "+1".into(), "carol".into(), None);
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;

        let backend = TestBackend::new(70, 10);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();

        let screen = buffer_to_string(&term);
        println!("\n===== RENDERED CHAT =====\n{screen}=========================");
        assert!(screen.contains('↳'), "nested reply arrow should render");
        // The reply is nested under the parent, showing the reply author (bob).
        assert!(screen.contains("↳ bob:"), "reply shows nested under parent with its author");
        // It must NOT also appear as a standalone timestamped line.
        assert!(!screen.contains("12:01"), "reply should not render in its own chronological row");
        // Reactions appear as an aggregated badge under the message.
        assert!(screen.contains("♥ 2"), "heart reaction aggregated to count 2");
        assert!(screen.contains("+1 1"), "thumbs-up reaction shown with count 1");
    }

    #[test]
    fn selected_message_shows_reply_chip() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));

        let net = &mut app.networks[0];
        let bi = net.ensure_buffer("#chan", BufferKind::Channel);
        net.buffers[bi].push(Line {
            time: "12:00".into(), kind: LineKind::Message, from: "alice".into(),
            text: "anyone around?".into(), msgid: Some("p1".into()), highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
        });
        net.buffers[bi].push(Line {
            time: "12:01".into(), kind: LineKind::Message, from: "bob".into(),
            text: "what's up".into(), msgid: Some("p2".into()), highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
        });
        // Select alice's message (Alt+Up Alt+Up).
        net.buffers[bi].selection = Some("p1".into());
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;
        app.input = "yes! here".into();
        app.cursor = app.input.len();

        let backend = TestBackend::new(70, 10);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();

        let screen = buffer_to_string(&term);
        println!("\n===== SELECTION + REPLY CHIP =====\n{screen}==================================");
        // The input prompt shows the reply target.
        assert!(screen.contains("→ alice"), "prompt shows the reply target chip");
        assert!(screen.contains("yes! here"), "composed text shown");
    }

    fn render_with_theme(theme: crate::theme::Theme) -> Terminal<TestBackend> {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        app.networks[0].buffers[bi].push(Line {
            time: "12:00".into(), kind: LineKind::Message, from: "alice".into(),
            text: "selected line".into(), msgid: Some("p1".into()), highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
        });
        app.networks[0].buffers[bi].selection = Some("p1".into());
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;
        app.theme = theme;
        let mut term = Terminal::new(TestBackend::new(60, 8)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        term
    }

    #[test]
    fn selection_highlight_respects_theme() {
        // The `terminal` theme uses reverse-video (legible on any background).
        let term = render_with_theme(crate::theme::terminal());
        let buf = term.backend().buffer();
        let area = *buf.area();
        let any_reversed = (0..area.height).any(|y| {
            (0..area.width).any(|x| buf[(x, y)].style().add_modifier.contains(Modifier::REVERSED))
        });
        assert!(any_reversed, "terminal theme selects with reverse-video");

        // The `dark` theme paints an explicit selection background.
        let term = render_with_theme(crate::theme::dark());
        let buf = term.backend().buffer();
        let area = *buf.area();
        let sel_bg = crate::theme::dark().sel_bg;
        let any_sel_bg = (0..area.height).any(|y| {
            (0..area.width).any(|x| buf[(x, y)].style().bg == Some(sel_bg))
        });
        assert!(any_sel_bg, "dark theme selects with a background bar");
    }

    #[test]
    fn selected_message_shows_action_hint() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        app.networks[0].buffers[bi].push(Line {
            time: "12:00".into(), kind: LineKind::Message, from: "alice".into(),
            text: "hi".into(), msgid: Some("m1".into()), highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
        });
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;

        // No selection: the status bar shows the generic help line.
        let mut term = Terminal::new(TestBackend::new(90, 12)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        assert!(buffer_to_string(&term).contains("^N/^P switch"), "generic help when nothing selected");

        // With a message selected, the hint replaces the help line.
        app.networks[0].buffers[bi].selection = Some("m1".into());
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        assert!(buffer_to_string(&term).contains("type to reply"), "selection shows the reply/react hint");

        // In react mode, the hint switches to the emoji instruction.
        app.react_mode = true;
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        assert!(buffer_to_string(&term).contains("insert an emoji"), "react mode shows the emoji hint");
    }

    #[test]
    fn chat_click_selects_message() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        // A message with a msgid (selectable) and one without (not selectable).
        app.networks[0].buffers[bi].push(Line {
            time: "12:00".into(), kind: LineKind::Message, from: "alice".into(),
            text: "click me".into(), msgid: Some("m1".into()), highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
        });
        app.networks[0].buffers[bi].push(Line {
            time: "12:01".into(), kind: LineKind::System, from: "".into(),
            text: "no msgid here".into(), msgid: None, highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
        });
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;

        let mut term = Terminal::new(TestBackend::new(70, 12)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();

        // The selectable message got a clickable row; the system line did not.
        let &(y, ref mid) = app.chat_rows.first().expect("a selectable message row");
        assert_eq!(mid, "m1");
        assert!(app.chat_rows.iter().all(|(_, m)| m == "m1"), "only msgid lines are clickable");

        // Click selects it; clicking again toggles the selection off.
        let chat_x0 = app.chat_x.0;
        crate::keys::click(&mut app, chat_x0 + 2, y);
        assert_eq!(app.active_buffer().unwrap().selection.as_deref(), Some("m1"));
        let y2 = app.chat_rows.iter().find(|(_, m)| m == "m1").unwrap().0;
        crate::keys::click(&mut app, chat_x0 + 2, y2);
        assert_eq!(app.active_buffer().unwrap().selection, None, "second click deselects");

        // A click left of the chat area (in the sidebar) is not a message hit.
        crate::keys::click(&mut app, 1, y);
        assert_eq!(app.active_buffer().unwrap().selection, None);
    }

    #[test]
    fn member_click_opens_query() {
        use crate::irc::MemberEntry;
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        app.networks[0].members.insert(
            "#chan".into(),
            vec![
                MemberEntry { nick: "alice".into(), prefixes: "@".into(), userhost: None, is_bot: false, is_away: true },
                MemberEntry { nick: "bob".into(), prefixes: String::new(), userhost: None, is_bot: true, is_away: false },
            ],
        );
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = true;

        let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();

        // Each member got a clickable row inside the member panel's x-range.
        let &(y, ref nick) = app
            .member_rows
            .iter()
            .find(|(_, n)| n == "bob")
            .expect("bob should have a clickable member row");
        assert_eq!(nick, "bob");
        let mx = app.member_x.0 + 1;
        crate::keys::click(&mut app, mx, y);

        // A query buffer with bob is now open and active.
        let active = app.active_buffer().unwrap();
        assert_eq!(active.name, "bob");
        assert!(matches!(active.kind, BufferKind::Query));
    }

    #[test]
    fn sidebar_click_switches_buffer() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        // status (buf 0) + two channels.
        app.networks[0].ensure_buffer("#one", BufferKind::Channel);
        let two = app.networks[0].ensure_buffer("#two", BufferKind::Channel);
        app.active = ActiveBuffer { net: 0, buf: 0 };
        app.show_members = false;

        let mut term = Terminal::new(TestBackend::new(70, 12)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();

        // The draw recorded a clickable row for #two; clicking it activates it.
        let &(y, net, buf) = app
            .sidebar_rows
            .iter()
            .find(|&&(_, n, b)| n == 0 && b == two)
            .expect("#two should have a clickable sidebar row");
        assert!(app.sidebar_w > 0, "sidebar width recorded");
        crate::keys::click(&mut app, 2, y);
        assert_eq!((app.active.net, app.active.buf), (net, buf));

        // A click in the chat area (past the sidebar) must not switch buffers,
        // even when it shares a row with a sidebar entry. Reset to status first
        // so a no-op is distinguishable from a switch.
        app.active = ActiveBuffer { net: 0, buf: 0 };
        let chat_x = app.sidebar_w + 5;
        crate::keys::click(&mut app, chat_x, y);
        assert_eq!((app.active.net, app.active.buf), (0, 0), "chat-area click is ignored");
    }

    #[test]
    fn orphan_reply_shows_a_hint_then_the_fetched_original() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        app.networks[0].buffers[bi].push(Line {
            time: "12:00".into(), kind: LineKind::Message, from: "bob".into(),
            text: "agreed".into(), msgid: Some("r1".into()), highlight: false,
            reply_to: Some("p0".into()), ts_iso: None, fmt: Vec::new(),
        });
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;
        app.show_sidebar = false;
        let screen = |app: &mut App| {
            let mut term = Terminal::new(TestBackend::new(70, 8)).unwrap();
            term.draw(|f| { draw(f, app); }).unwrap();
            let buf = term.backend().buffer().clone();
            (0..buf.area.height)
                .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(screen(&mut app).contains("/original"));
        app.networks[0].buffers[bi].reply_context.insert("p0".into(), Line {
            kind: LineKind::Message, from: "alice".into(), ..Line::system("ship it on friday?")
        });
        let s = screen(&mut app);
        assert!(s.contains("alice: ship it on friday?") && !s.contains("/original"));
    }

    #[test]
    fn member_avatar_is_drawn_before_the_nick() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let mut images = Images::new(Picker::from_fontsize((14, 30)), img_tx);
        images.picker.set_protocol_type(ratatui_image::picker::ProtocolType::Iterm2);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        app.networks[0].members.insert("#chan".into(), vec![
            crate::irc::MemberEntry { nick: "alice".into(), prefixes: String::new(), userhost: None, is_bot: false, is_away: false },
            crate::irc::MemberEntry { nick: "bob".into(), prefixes: String::new(), userhost: None, is_bot: false, is_away: false },
        ]);
        let url = "https://example.com/a.png".to_string();
        app.networks[0].user_meta.entry("alice".into()).or_default().insert("avatar".into(), url.clone());
        let proto = app.images.picker.new_resize_protocol(image::DynamicImage::new_rgba8(4, 4));
        app.images.map.insert(url, ImageState::Ready { proto, w: 4, h: 4 });
        app.inline_images = true;
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_sidebar = false;
        app.show_members = true;

        let mut term = Terminal::new(TestBackend::new(80, 8)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        let buf = term.backend().buffer();
        let row_of = |needle: &str| {
            (0..buf.area.height).find_map(|y| {
                let line: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect();
                line.find(needle).map(|_| y)
            })
        };
        let y = row_of("alice").expect("alice listed");
        let has_escape = (0..buf.area.width).any(|x| buf[(x, y)].symbol().contains("1337"));
        assert!(has_escape, "an iTerm2 image escape sits on alice's row");
        // bob has no avatar but keeps the column, so nicks line up.
        let col = |y: u16, name: &str| {
            let line: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol().chars().next().unwrap_or(' ')).collect();
            line.find(name)
        };
        let yb = row_of("bob").unwrap();
        assert_eq!(col(y, "alice"), col(yb, "bob"));
    }

    #[test]
    fn avatar_size_placeholder_is_filled() {
        assert_eq!(avatar_url("https://x.example/a/{size}.png"), "https://x.example/a/64.png");
        assert_eq!(avatar_url("https://x.example/a.png"), "https://x.example/a.png");
    }

    #[test]
    fn member_subtitle_shows_profile_beyond_the_nick() {
        let (out, _r) = mpsc::channel(8);
        std::mem::forget(_r);
        let mut net = Network::new(0, net_cfg(), out);
        assert!(member_subtitle(&net, "alice", 20).is_none());
        let p = net.user_meta.entry("alice".into()).or_default();
        p.insert("display-name".into(), "Alice".into()); // same as the nick: skipped
        p.insert("pronouns".into(), "she/her".into());
        assert_eq!(member_subtitle(&net, "Alice", 20).as_deref(), Some(" she/her"));
        net.user_meta.get_mut("alice").unwrap().insert("display-name".into(), "Alice Liddell".into());
        assert_eq!(member_subtitle(&net, "alice", 40).as_deref(), Some(" Alice Liddell · she/her"));
        let cut = member_subtitle(&net, "alice", 10).unwrap();
        assert!(cut.ends_with('…') && cut.width() <= 10);
    }

    #[test]
    fn consecutive_messages_from_one_nick_share_a_nick_label() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        for (time, who, txt) in [
            ("12:00", "alice", "first"),
            ("12:00", "alice", "second"),
            ("12:01", "alice", "third"),
            ("12:01", "bob", "other"),
            ("12:02", "alice", "again"),
        ] {
            app.networks[0].buffers[bi].push(Line {
                time: time.into(), kind: LineKind::Message, from: who.into(),
                text: txt.into(), msgid: None, highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
            });
        }
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;
        app.show_sidebar = false;
        let mut term = Terminal::new(TestBackend::new(60, 9)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect();
        let row = |needle: &str| rows.iter().find(|r| r.contains(needle)).unwrap().clone();
        assert!(row("first").contains("12:00 alice first"));
        // Same minute: neither time nor nick, text aligned under "first".
        let second = row("second");
        assert!(!second.contains("alice") && !second.contains("12:00"));
        assert_eq!(second.find("second"), row("first").find("first"));
        // Minute changed: the time shows, the nick still doesn't.
        let third = row("third");
        assert!(third.contains("12:01") && !third.contains("alice"));
        // Someone else in between starts a new run.
        assert!(row("other").contains("bob"));
        assert!(row("again").contains("12:02 alice again"));
    }

    #[test]
    fn real_server_messages_group_too() {
        use crate::irc::{Event, MsgMeta};
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        app.active = ActiveBuffer { net: 0, buf: bi };
        for (i, txt) in ["uno", "dos", "tres"].iter().enumerate() {
            app.apply_event(0, Event::Privmsg {
                target: "#chan".into(), nick: "alice".into(), body: (*txt).into(),
                meta: MsgMeta {
                    server_time_hhmm: Some("14:05".into()),
                    server_time_iso: Some(format!("2026-11-15T13:05:0{i}.000Z")),
                    msgid: Some(format!("m{i}")),
                    ..MsgMeta::default()
                },
            });
        }
        app.show_members = false;
        app.show_sidebar = false;
        let mut term = Terminal::new(TestBackend::new(60, 9)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect();
        let n = rows.iter().filter(|r| r.contains("alice")).count();
        assert_eq!(n, 1, "rows:\n{}", rows.join("\n"));
    }

    #[test]
    fn mirc_formatting_is_drawn_and_survives_wrapping() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        // Wide enough to wrap inside the bold stretch on a 30-column screen.
        app.networks[0].buffers[bi].push(
            Line {
                kind: LineKind::Message,
                from: "alice".into(),
                time: "12:00".into(),
                ..Line::system("plain \x02bold words that go on and wrap\x02 \x034,2red\x03 \x1ditalic")
            }
            .formatted(),
        );
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;
        app.show_sidebar = false;
        app.input = "a\x02b\x0304c".into();
        app.cursor = app.input.len();
        let mut term = Terminal::new(TestBackend::new(30, 10)).unwrap();
        let mut cursor = None;
        term.draw(|f| cursor = draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect();
        // The cell holding the first character of `needle`.
        let cell = |needle: &str| {
            let (y, row) = rows.iter().enumerate().find(|(_, r)| r.contains(needle)).expect(needle);
            let x = row[..row.find(needle).unwrap()].chars().count();
            buf[(x as u16, y as u16)].clone()
        };
        assert!(!rows.iter().any(|r| r.contains('\x02')), "codes are never drawn");
        assert!(!cell("plain").modifier.contains(Modifier::BOLD));
        assert!(cell("bold").modifier.contains(Modifier::BOLD));
        assert!(cell("wrap").modifier.contains(Modifier::BOLD), "bold carries onto the wrapped row");
        let red = cell("red");
        assert_eq!((red.fg, red.bg), (Color::LightRed, Color::Blue));
        assert!(!red.modifier.contains(Modifier::BOLD));
        assert!(cell("italic").modifier.contains(Modifier::ITALIC));
        // The composer shows each code as a marker and styles what follows.
        let input_row = rows.iter().position(|r| r.contains("aBbC04c")).expect("composer markers");
        let x0 = rows[input_row].find("aBbC04c").unwrap() as u16;
        let c = &buf[(x0 + 6, input_row as u16)];
        assert!(c.modifier.contains(Modifier::BOLD));
        assert_eq!(c.fg, Color::LightRed);
        assert_eq!(cursor, Some((x0 + 7, input_row as u16)), "cursor counts the markers");
    }

    #[test]
    fn ignored_lines_are_hidden_until_unignored() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        for (who, txt) in [("alice", "visible line"), ("troll", "hidden line")] {
            app.networks[0].buffers[bi].push(Line {
                time: "12:00".into(), kind: LineKind::Message, from: who.into(),
                text: txt.into(), msgid: None, highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
            });
        }
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;
        app.show_sidebar = false;
        let screen = |app: &mut App| {
            let mut term = Terminal::new(TestBackend::new(60, 8)).unwrap();
            term.draw(|f| { draw(f, app); }).unwrap();
            let buf = term.backend().buffer().clone();
            (0..buf.area.height)
                .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };
        app.ignored_nicks = vec!["troll".into()];
        let s = screen(&mut app);
        assert!(s.contains("visible line") && !s.contains("hidden line"));
        app.ignored_nicks.clear();
        assert!(screen(&mut app).contains("hidden line"), "unignore is retroactive");
    }

    #[test]
    fn dimmed_nick_renders_muted() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        for (time, who, txt) in [("12:00", "alice", "hi all"), ("12:01", "bob", "spam spam")] {
            app.networks[0].buffers[bi].push(Line {
                time: time.into(), kind: LineKind::Message, from: who.into(),
                text: txt.into(), msgid: None, highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
            });
        }
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;
        app.show_sidebar = false;
        app.dimmed_nicks = vec!["bob".into()];
        let theme = crate::theme::dark();
        app.theme = theme.clone();

        let mut term = Terminal::new(TestBackend::new(60, 8)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        let buf = term.backend().buffer();
        let area = *buf.area();

        // alice isn't dimmed, so her per-nick color still shows somewhere.
        let alice_color = theme.nick("alice");
        let alice_shown = (0..area.height).any(|y| {
            (0..area.width).any(|x| buf[(x, y)].style().fg == Some(alice_color))
        });
        assert!(alice_shown, "a non-dimmed nick keeps its bright color");

        // bob is dimmed: his whole line is recolored to the muted dim tone,
        // with no bold left on the nick.
        let mut found = false;
        for y in 0..area.height {
            let row: String = (0..area.width).map(|x| buf[(x, y)].symbol()).collect();
            if !row.contains("bob") {
                continue;
            }
            found = true;
            for x in 0..area.width {
                let cell = &buf[(x, y)];
                if cell.symbol().trim().is_empty() {
                    continue;
                }
                assert_eq!(cell.style().fg, Some(theme.dim), "dimmed row uses the muted tone");
                assert!(!cell.style().add_modifier.contains(Modifier::BOLD), "dimmed row drops bold");
            }
        }
        assert!(found, "bob's line should be on screen");
    }

    #[test]
    fn classify_and_scan_channel_and_url_tokens() {
        // Channels (with trailing punctuation trimmed) and URLs are recognised;
        // plain words and bare prefixes are not.
        assert!(matches!(classify_token("#botnet", "#&"), Some(ClickLink::Channel(c)) if c == "#botnet"));
        assert!(matches!(classify_token("##rust", "#&"), Some(ClickLink::Channel(c)) if c == "##rust"));
        assert!(matches!(classify_token("#chan,", "#&"), Some(ClickLink::Channel(c)) if c == "#chan"));
        assert!(matches!(classify_token("&local", "#&"), Some(ClickLink::Channel(c)) if c == "&local"));
        assert!(matches!(classify_token("https://ex.com/x).", "#&"), Some(ClickLink::Url(u)) if u == "https://ex.com/x"));
        assert!(classify_token("hello", "#&").is_none());
        assert!(classify_token("#", "#&").is_none());

        // Column offsets in a laid-out row account for the leading gutter text.
        let mut out = Vec::new();
        scan_row_links("ab #foo cd", 0, 5, "#&", &mut out);
        assert_eq!(out.len(), 1);
        let (y, cs, ce, link) = &out[0];
        assert_eq!((*y, *cs, *ce), (5, 3, 7)); // "#foo" occupies cols 3..7
        assert!(matches!(link, ClickLink::Channel(c) if c == "#foo"));
    }

    #[test]
    fn chat_click_on_channel_name_joins_it() {
        use crate::irc::Outgoing;
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, mut out_rx) = mpsc::channel(8);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        app.networks[0].buffers[bi].push(Line {
            time: "12:00".into(), kind: LineKind::Message, from: "alice".into(),
            text: "join #other now".into(), msgid: Some("m1".into()), highlight: false, reply_to: None, ts_iso: None, fmt: Vec::new(),
        });
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;

        let mut term = Terminal::new(TestBackend::new(70, 12)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();

        // "#other" registered a clickable channel span.
        let (y, cs, _ce, _l) = app
            .chat_links
            .iter()
            .find(|(_, _, _, l)| matches!(l, ClickLink::Channel(c) if c == "#other"))
            .cloned()
            .expect("channel link recorded");

        crate::keys::click(&mut app, cs, y);
        // It joined and focused the new channel buffer.
        assert!(matches!(
            out_rx.try_recv(),
            Ok(Outgoing::Raw { cmd, args }) if cmd == "JOIN" && args == vec!["#other".to_string()]
        ));
        assert_eq!(app.active_buffer().unwrap().name, "#other");
    }

    #[test]
    fn read_marker_separator_renders_between_read_and_unread() {
        let (img_tx, _r) = mpsc::channel(1);
        std::mem::forget(_r);
        let images = Images::new(Picker::from_fontsize((8, 16)), img_tx);
        let mut app = App::new(AppConfig::default(), images);
        let (out, _r2) = mpsc::channel(8);
        std::mem::forget(_r2);
        app.networks.push(Network::new(0, net_cfg(), out));
        let bi = app.networks[0].ensure_buffer("#chan", BufferKind::Channel);
        app.networks[0].buffers[bi].push(Line {
            time: "12:00".into(), kind: LineKind::Message, from: "alice".into(),
            text: "old one".into(), msgid: Some("m1".into()), highlight: false, reply_to: None,
            ts_iso: Some("2026-01-01T09:00:00.000Z".into()),
            fmt: Vec::new(),
        });
        app.networks[0].buffers[bi].push(Line {
            time: "12:05".into(), kind: LineKind::Message, from: "bob".into(),
            text: "brand new".into(), msgid: Some("m2".into()), highlight: false, reply_to: None,
            ts_iso: Some("2026-01-01T10:00:00.000Z".into()),
            fmt: Vec::new(),
        });
        // We last read up to the first message.
        app.networks[0].buffers[bi].read_marker = Some("2026-01-01T09:00:00.000Z".into());
        app.active = ActiveBuffer { net: 0, buf: bi };
        app.show_members = false;

        let mut term = Terminal::new(TestBackend::new(70, 12)).unwrap();
        term.draw(|f| { draw(f, &mut app); }).unwrap();
        let screen = buffer_to_string(&term);
        let sep = screen.find("new messages").expect("separator label renders");
        let old = screen.find("old one").expect("read message renders");
        let new = screen.find("brand new").expect("unread message renders");
        assert!(old < sep && sep < new, "separator sits between the read and unread messages");
    }
}
