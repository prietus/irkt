//! mIRC-style text formatting: bold, italic, underline, strikethrough,
//! reverse and colors (the 0-98 palette plus `\x04` hex colors).
//!
//! A raw message is split into [`Seg`]ments — text runs and the control codes
//! between them. Buffer lines keep the text *plain* (so mentions, URLs and
//! search never see a control byte) alongside the [`Runs`] that style it; the
//! composer keeps the raw codes and draws them as visible markers.

use std::ops::Range;

use ratatui::style::{Color, Modifier, Style};

pub const BOLD: char = '\x02';
pub const COLOR: char = '\x03';
pub const HEX_COLOR: char = '\x04';
pub const RESET: char = '\x0f';
pub const MONOSPACE: char = '\x11';
pub const REVERSE: char = '\x16';
pub const ITALIC: char = '\x1d';
pub const STRIKE: char = '\x1e';
pub const UNDERLINE: char = '\x1f';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrcColor {
    /// A palette index, 0-98.
    Idx(u8),
    Rgb(u8, u8, u8),
}

/// The formatting in effect over a stretch of text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fmt {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub reverse: bool,
    pub fg: Option<IrcColor>,
    pub bg: Option<IrcColor>,
}

/// Style changes over a plain string: each entry applies from its byte offset
/// until the next one. Empty when the text is unformatted.
pub type Runs = Vec<(usize, Fmt)>;

/// A piece of a raw message: a run of text, or one control code together with
/// its color arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seg {
    pub range: Range<usize>,
    pub code: bool,
    /// The formatting in effect over this text (for a code: after it).
    pub fmt: Fmt,
}

pub fn is_code(c: char) -> bool {
    matches!(c, BOLD | COLOR | HEX_COLOR | RESET | MONOSPACE | REVERSE | ITALIC | STRIKE | UNDERLINE)
}

/// Split a raw message into text and control-code segments.
pub fn segments(raw: &str) -> Vec<Seg> {
    let b = raw.as_bytes();
    let mut out: Vec<Seg> = Vec::new();
    let mut fmt = Fmt::default();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if !b[i].is_ascii() || !is_code(c) {
            // Text up to the next code (codes are ASCII, so byte scanning
            // can't land inside a multi-byte character).
            let start = i;
            while i < b.len() && !(b[i].is_ascii() && is_code(b[i] as char)) {
                i += 1;
            }
            out.push(Seg { range: start..i, code: false, fmt });
            continue;
        }
        let start = i;
        i += 1;
        match c {
            BOLD => fmt.bold = !fmt.bold,
            ITALIC => fmt.italic = !fmt.italic,
            UNDERLINE => fmt.underline = !fmt.underline,
            STRIKE => fmt.strike = !fmt.strike,
            REVERSE => fmt.reverse = !fmt.reverse,
            RESET => fmt = Fmt::default(),
            COLOR => {
                let digits = |at: usize| b[at..].iter().take(2).take_while(|d| d.is_ascii_digit()).count();
                let num = |r: Range<usize>| raw[r].parse::<u8>().ok().filter(|n| *n < 99).map(IrcColor::Idx);
                let n = digits(i);
                if n == 0 {
                    // A bare ^C clears both colors.
                    fmt.fg = None;
                    fmt.bg = None;
                } else {
                    fmt.fg = num(i..i + n);
                    i += n;
                    // A comma only belongs to the code when a digit follows.
                    if b.get(i) == Some(&b',') {
                        let m = digits(i + 1);
                        if m > 0 {
                            fmt.bg = num(i + 1..i + 1 + m);
                            i += 1 + m;
                        }
                    }
                }
            }
            HEX_COLOR => {
                let hex = |at: usize| -> Option<IrcColor> {
                    let h = raw.get(at..at + 6).filter(|h| h.bytes().all(|x| x.is_ascii_hexdigit()))?;
                    let v = u32::from_str_radix(h, 16).ok()?;
                    Some(IrcColor::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
                };
                match hex(i) {
                    None => {
                        fmt.fg = None;
                        fmt.bg = None;
                    }
                    Some(fg) => {
                        fmt.fg = Some(fg);
                        i += 6;
                        if b.get(i) == Some(&b',')
                            && let Some(bg) = hex(i + 1)
                        {
                            fmt.bg = Some(bg);
                            i += 7;
                        }
                    }
                }
            }
            _ => {} // monospace: nothing to draw differently in a terminal
        }
        out.push(Seg { range: start..i, code: true, fmt });
    }
    out
}

/// Separate a raw message into its plain text and the runs that style it.
pub fn parse(raw: &str) -> (String, Runs) {
    if !raw.contains(is_code) {
        return (raw.to_string(), Vec::new());
    }
    let mut plain = String::with_capacity(raw.len());
    let mut runs: Runs = Vec::new();
    for seg in segments(raw) {
        if seg.code {
            continue;
        }
        let last = runs.last().map(|r| r.1).unwrap_or_default();
        if seg.fmt != last {
            runs.push((plain.len(), seg.fmt));
        }
        plain.push_str(&raw[seg.range]);
    }
    (plain, runs)
}

/// The plain text of a raw message, formatting dropped.
pub fn strip(raw: &str) -> String {
    parse(raw).0
}

/// The letter a control code is drawn as in the composer.
pub fn marker(c: char) -> char {
    match c {
        BOLD => 'B',
        ITALIC => 'I',
        UNDERLINE => 'U',
        STRIKE => 'S',
        REVERSE => 'R',
        RESET => 'O',
        COLOR => 'C',
        HEX_COLOR => 'H',
        MONOSPACE => 'M',
        other => other,
    }
}

impl Fmt {
    /// Layer this formatting over `base` (the line's own themed style).
    pub fn apply(&self, base: Style) -> Style {
        let mut s = base;
        let mut m = Modifier::empty();
        if self.bold {
            m |= Modifier::BOLD;
        }
        if self.italic {
            m |= Modifier::ITALIC;
        }
        if self.underline {
            m |= Modifier::UNDERLINED;
        }
        if self.strike {
            m |= Modifier::CROSSED_OUT;
        }
        if self.reverse {
            m |= Modifier::REVERSED;
        }
        s = s.add_modifier(m);
        if let Some(c) = self.fg {
            s = s.fg(c.to_color());
        }
        if let Some(c) = self.bg {
            s = s.bg(c.to_color());
        }
        s
    }
}

/// xterm-256 equivalents of mIRC colors 16-98.
const EXTENDED: [u8; 83] = [
    52, 94, 100, 58, 22, 29, 23, 24, 17, 54, 53, 89, //
    88, 130, 142, 64, 28, 35, 30, 25, 18, 91, 90, 125, //
    124, 166, 184, 106, 34, 49, 37, 33, 19, 129, 127, 161, //
    196, 208, 226, 154, 46, 86, 51, 75, 21, 171, 201, 198, //
    203, 215, 227, 191, 83, 122, 87, 111, 63, 177, 207, 205, //
    217, 223, 229, 193, 157, 158, 159, 153, 147, 183, 219, 212, //
    16, 233, 235, 237, 239, 241, 244, 247, 250, 254, 231,
];

impl IrcColor {
    /// The first sixteen map to the terminal's own palette, so they follow
    /// the user's color scheme like every other client's do.
    pub fn to_color(self) -> Color {
        match self {
            IrcColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
            IrcColor::Idx(n) => match n {
                0 => Color::White,
                1 => Color::Black,
                2 => Color::Blue,
                3 => Color::Green,
                4 => Color::LightRed,
                5 => Color::Red,
                6 => Color::Magenta,
                7 => Color::Yellow,
                8 => Color::LightYellow,
                9 => Color::LightGreen,
                10 => Color::Cyan,
                11 => Color::LightCyan,
                12 => Color::LightBlue,
                13 => Color::LightMagenta,
                14 => Color::DarkGray,
                15 => Color::Gray,
                n => EXTENDED.get(n as usize - 16).map(|i| Color::Indexed(*i)).unwrap_or(Color::Reset),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_has_no_runs() {
        assert_eq!(parse("hola, 3,4 y más"), ("hola, 3,4 y más".to_string(), vec![]));
    }

    #[test]
    fn toggles_and_reset() {
        let (plain, runs) = parse("a \x02bold\x02 \x1dit\x1fboth\x0f end");
        assert_eq!(plain, "a bold itboth end");
        let bold = Fmt { bold: true, ..Fmt::default() };
        let it = Fmt { italic: true, ..Fmt::default() };
        let both = Fmt { italic: true, underline: true, ..Fmt::default() };
        assert_eq!(runs, vec![(2, bold), (6, Fmt::default()), (7, it), (9, both), (13, Fmt::default())]);
    }

    #[test]
    fn colors_take_at_most_two_digits_and_an_optional_background() {
        let (plain, runs) = parse("\x034red\x03,1 \x0312,5x\x03 \x030455");
        assert_eq!(plain, "red,1 x 55");
        assert_eq!(runs[0], (0, Fmt { fg: Some(IrcColor::Idx(4)), ..Fmt::default() }));
        // A bare ^C clears the color; the comma after it is ordinary text.
        assert_eq!(runs[1], (3, Fmt::default()));
        assert_eq!(runs[2], (6, Fmt { fg: Some(IrcColor::Idx(12)), bg: Some(IrcColor::Idx(5)), ..Fmt::default() }));
        assert_eq!(runs[3], (7, Fmt::default()));
        assert_eq!(runs[4], (8, Fmt { fg: Some(IrcColor::Idx(4)), ..Fmt::default() }));
    }

    #[test]
    fn color_99_is_the_default_and_hex_colors_parse() {
        let (plain, runs) = parse("\x034a\x0399b\x04ff8000,000000c");
        assert_eq!(plain, "abc");
        assert_eq!(runs[1], (1, Fmt::default()));
        assert_eq!(
            runs[2],
            (2, Fmt { fg: Some(IrcColor::Rgb(255, 128, 0)), bg: Some(IrcColor::Rgb(0, 0, 0)), ..Fmt::default() })
        );
    }

    #[test]
    fn codes_next_to_multibyte_text() {
        let (plain, runs) = parse("ñ\x02ñ\x02ñ");
        assert_eq!(plain, "ñññ");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].0, 2);
        assert_eq!(runs[1].0, 4);
    }
}
