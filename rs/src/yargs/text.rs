//! yargs' own text (its --help pages and usage-error messages) in the
//! language and at the width yargs would print them.
//!
//! - The language: y18n's locale file for the locale yargs guesses (LC_ALL,
//!   then LC_MESSAGES, LANG, LANGUAGE, else `en_US`; `.` or `:` and what
//!   follows dropped), falling back to the part before `_`, as y18n
//!   resolves it; a locale without a file keeps the English keys. The
//!   strings of every locale yargs ships are in `cli_table.rs` (`LOCALES`).
//! - The width: yargs wraps at the smaller of 80 and `process.stdout.columns`
//!   (a terminal's width; 80 off a terminal), or not at all with
//!   `YARGS_DISABLE_WRAP`.
//!
//! A help page is the rows yargs' usage.help() gives cliui, recorded from
//! yargs by scripts/cli-table.ts, with U+E000 `key` U+E001 where y18n
//! translates. They are laid out here by a port of cliui 9, wrap-ansi 9 and
//! string-width 7 (no ANSI escapes: the generator refuses texts with any).

use super::js;
use crate::cli_table::{DEFAULT_IGNORABLE, EMOJI_REGEX, LOCALES, PAGES, ROWS, WIDE};

// ─────────────────────────────── the table's types ───────────────────────────────

/// A y18n string: plain, or `{ one, other }` for `__n`.
#[derive(Clone, Copy, Debug)]
pub enum Tr {
    S(&'static str),
    N(&'static str, &'static str),
}

/// One of yargs' locale files.
#[derive(Debug)]
pub struct Locale {
    pub name: &'static str,
    pub strings: &'static [(&'static str, Tr)],
}

/// A cliui column, as yargs gives it.
#[derive(Debug)]
pub struct Col {
    pub text: &'static str,
    pub padding: Option<[u16; 4]>,
    /// A width yargs measured with its `maxWidth()` (+ 4), before it is cut to
    /// half the wrap width.
    pub width: Option<u16>,
    /// `align: "right"`.
    pub right: bool,
}

/// An argument of `ui.div()` / `ui.span()`.
#[derive(Debug)]
pub enum Arg {
    Str(&'static str),
    Col(Col),
}

/// One `ui.div(…)` (or `ui.span(…)`) call.
#[derive(Debug)]
pub struct Row {
    pub span: bool,
    pub args: &'static [Arg],
}

// ─────────────────────────────── messages ───────────────────────────────

/// Part of a usage-error message.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// Text yargs does not translate (ts/cli.ts' own messages).
    Lit(String),
    /// `__(key, ...args)`.
    S(&'static str, Vec<String>),
    /// `__n(singular, plural, n, ...args)`.
    N(&'static str, &'static str, f64, Vec<String>),
}

/// A usage-error message, translated when it is printed.
#[derive(Clone, Debug, PartialEq)]
pub struct Msg(pub Vec<Piece>);

impl Msg {
    pub fn lit(s: impl Into<String>) -> Msg {
        Msg(vec![Piece::Lit(s.into())])
    }
}

/// The message JavaScriptCore gives the TypeError yargs throws building its
/// help when an unknown option camel-cases to an Object.prototype member
/// (`--to-string`): main() prints it (ts/cli.ts `main().catch`).
pub const HELP_CRASH: &str = "(options.alias[alias] || []).indexOf is not a function. (In '(options.alias[alias] || []).indexOf(key)', '(options.alias[alias] || []).indexOf' is undefined)";

// ─────────────────────────────── the language and the width ───────────────────────────────

/// How yargs writes its text here.
#[derive(Clone, Copy, Debug)]
pub struct Text {
    strings: &'static [(&'static str, Tr)],
    /// The wrap width; `None`: not wrapped.
    wrap: Option<usize>,
}

impl Text {
    /// yargs' language and width for this environment: `env` is
    /// `process.env` once ts/cli.ts has loaded its dotenv files.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Text {
        let truthy = |k: &str| env(k).filter(|v| !v.is_empty());
        let wrap = if truthy("YARGS_DISABLE_WRAP").is_some() { None } else { Some(window_width()) };
        let raw = truthy("LC_ALL")
            .or_else(|| truthy("LC_MESSAGES"))
            .or_else(|| truthy("LANG"))
            .or_else(|| truthy("LANGUAGE"))
            .unwrap_or_else(|| "en_US".into());
        Text::new(&guessed_locale(&raw), wrap)
    }

    /// yargs with `.locale(locale)` and `.wrap(wrap)`.
    pub fn new(locale: &str, wrap: Option<usize>) -> Text {
        Text { strings: locale_file(locale).map_or(&[], |l| l.strings), wrap }
    }

    fn entry(&self, key: &str) -> Option<Tr> {
        self.strings.iter().find(|(k, _)| *k == key).map(|(_, t)| *t)
    }

    /// y18n's `__(key)`: the translation, or the key.
    fn tr(&self, key: &'static str) -> &'static str {
        match self.entry(key) {
            Some(Tr::S(s)) if !s.is_empty() => s,
            _ => key,
        }
    }

    /// The message as yargs gives it to `.fail()`.
    pub fn message(&self, m: &Msg) -> String {
        let mut out = String::new();
        for p in &m.0 {
            match p {
                Piece::Lit(s) => out.push_str(s),
                Piece::S(key, args) => out.push_str(&format(self.tr(key), args)),
                Piece::N(singular, plural, n, args) => {
                    let one = *n == 1.0;
                    let s = match self.entry(singular) {
                        Some(Tr::N(o, other)) => if one { o } else { other },
                        _ => if one { singular } else { plural },
                    };
                    out.push_str(&format(s, args));
                }
            }
        }
        out
    }

    /// A help page (`PAGES[page]`), as usage.help() returns it.
    pub fn help(&self, page: u16) -> String {
        let mut ui = Ui { width: self.wrap.unwrap_or(80), wrap: self.wrap.is_some(), rows: Vec::new() };
        for &r in PAGES[page as usize] {
            let row = &ROWS[r as usize];
            let args: Vec<UiArg> = row.args.iter().map(|a| match a {
                Arg::Str(s) => UiArg::Str(self.translate(s)),
                Arg::Col(c) => UiArg::Col(UiCol {
                    text: self.translate(c.text),
                    padding: c.padding.map(|p| p.map(i64::from)),
                    width: c.width.map(|w| self.column_width(w)),
                    right: c.right,
                }),
            }).collect();
            let i = ui.div(args);
            if row.span {
                ui.rows[i].span = true;
            }
        }
        trim_end(&ui.render()).to_string()
    }

    /// `maxWidth(…) + 4`: the width measured, cut to half the wrap width.
    fn column_width(&self, w: u16) -> i64 {
        let w = i64::from(w);
        match self.wrap {
            Some(wrap) => (w - 4).min(wrap as i64 / 2) + 4,
            None => w,
        }
    }

    /// The marked strings, translated.
    fn translate(&self, s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(i) = rest.find('\u{E000}') {
            out.push_str(&rest[..i]);
            let after = &rest[i + '\u{E000}'.len_utf8()..];
            let Some(j) = after.find('\u{E001}') else {
                out.push_str(&rest[i..]);
                return out;
            };
            let key = &after[..j];
            match self.strings.iter().find(|(k, _)| *k == key) {
                Some((_, Tr::S(t))) if !t.is_empty() => out.push_str(t),
                _ => out.push_str(key),
            }
            rest = &after[j + '\u{E001}'.len_utf8()..];
        }
        out.push_str(rest);
        out
    }
}

/// `locale.replace(/[.:].*/, "")`: the first `.` or `:` and what follows, up
/// to a line terminator (`.` matches none).
fn guessed_locale(raw: &str) -> String {
    match raw.find(['.', ':']) {
        Some(i) => {
            let rest = &raw[i..];
            let end = rest.find(['\n', '\r', '\u{2028}', '\u{2029}']).unwrap_or(rest.len());
            format!("{}{}", &raw[..i], &rest[end..])
        }
        None => raw.to_string(),
    }
}

/// The locale file y18n reads for `locale`: `<locale>.json` in yargs'
/// locales directory, else (for `xx_YY`) `<xx>.json`; none, and y18n keeps
/// the English keys. A file system that ignores case (macOS, Windows) finds a
/// file whatever the case typed.
fn locale_file(locale: &str) -> Option<&'static Locale> {
    file_in_locales(locale).or_else(|| {
        if locale.contains('_') {
            file_in_locales(locale.split('_').next().unwrap_or(""))
        } else {
            None
        }
    })
}

/// `path.resolve(locales, "./", name + ".json")`, when that is one of the
/// files there.
fn file_in_locales(name: &str) -> Option<&'static Locale> {
    let file = format!("{name}.json");
    let seps: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    if file.starts_with(seps) || (cfg!(windows) && file.as_bytes().get(1) == Some(&b':')) {
        return None;
    }
    // Resolved from .../node_modules/yargs/locales: only a path that ends
    // back in it names one of its files.
    let base = ["node_modules", "yargs", "locales"];
    let mut parts: Vec<&str> = base.to_vec();
    for p in file.split(seps) {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    if parts.len() != base.len() + 1 || parts[..base.len()] != base {
        return None;
    }
    let leaf = parts[base.len()].strip_suffix(".json")?;
    let found = |l: &&Locale| if cfg!(any(target_os = "macos", windows)) { l.name.eq_ignore_ascii_case(leaf) } else { l.name == leaf };
    // Windows drops trailing dots and spaces from a file name.
    let found_win = |l: &&Locale| cfg!(windows) && l.name.eq_ignore_ascii_case(leaf.trim_end_matches(['.', ' ']));
    LOCALES.iter().find(found).or_else(|| LOCALES.iter().find(found_win))
}

/// node's `util.format(fmt, ...args)` for string arguments: each `%s` takes
/// the next one, `%%` is `%`, and what is left is appended after a space.
fn format(f: &str, args: &[String]) -> String {
    if args.is_empty() {
        return f.to_string();
    }
    let mut out = String::new();
    let mut next = args.iter();
    let mut chars = f.chars().peekable();
    let mut left = args.len();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.peek() {
                Some('s') if left > 0 => {
                    chars.next();
                    out.push_str(next.next().expect("counted"));
                    left -= 1;
                    continue;
                }
                Some('%') => {
                    chars.next();
                    out.push('%');
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    for a in next {
        out.push(' ');
        out.push_str(a);
    }
    out
}

/// yargs' wrap width: the smaller of 80 and the terminal's width when stdout
/// is a terminal (bun's `process.stdout.columns`), else 80.
fn window_width() -> usize {
    match terminal_columns() {
        Some(c) if c > 0 => usize::from(c).min(80),
        _ => 80,
    }
}

#[cfg(unix)]
fn terminal_columns() -> Option<u16> {
    // SAFETY: isatty only inspects the descriptor.
    if unsafe { libc::isatty(1) } != 1 {
        return None;
    }
    let mut ws = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ writes one winsize into the struct it is given.
    let r = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut ws as *mut libc::winsize) };
    (r == 0).then_some(ws.ws_col)
}

/// The console's width as libuv gives it to bun (uv_tty_get_winsize: the
/// screen buffer's width), when stdout is a console.
#[cfg(windows)]
fn terminal_columns() -> Option<u16> {
    #[repr(C)]
    #[derive(Default)]
    struct Coord {
        x: i16,
        y: i16,
    }
    #[repr(C)]
    #[derive(Default)]
    struct SmallRect {
        left: i16,
        top: i16,
        right: i16,
        bottom: i16,
    }
    #[repr(C)]
    #[derive(Default)]
    struct ScreenBufferInfo {
        size: Coord,
        cursor: Coord,
        attributes: u16,
        window: SmallRect,
        max_window: Coord,
    }
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut core::ffi::c_void;
        fn GetConsoleScreenBufferInfo(console: *mut core::ffi::c_void, info: *mut ScreenBufferInfo) -> i32;
    }
    let mut info = ScreenBufferInfo::default();
    // SAFETY: GetStdHandle takes no pointer; GetConsoleScreenBufferInfo
    // writes one CONSOLE_SCREEN_BUFFER_INFO, and fails on a handle that is
    // not a console's (a pipe, a file, NUL).
    let ok = unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        !h.is_null() && h as isize != -1 && GetConsoleScreenBufferInfo(h, &mut info) != 0
    };
    let _ = (&info.cursor, info.attributes, &info.window, &info.max_window, info.size.y);
    ok.then(|| u16::try_from(info.size.x).unwrap_or(0))
}

#[cfg(not(any(unix, windows)))]
fn terminal_columns() -> Option<u16> {
    None
}

/// `String.prototype.trimEnd()`.
fn trim_end(s: &str) -> &str {
    s.trim_end_matches(js::is_space)
}

/// `String.prototype.trimStart()`.
fn trim_start(s: &str) -> &str {
    s.trim_start_matches(js::is_space)
}

// ─────────────────────────────── cliui ───────────────────────────────

#[derive(Clone, Debug)]
struct UiCol {
    text: String,
    padding: Option<[i64; 4]>,
    width: Option<i64>,
    right: bool,
}

enum UiArg {
    Str(String),
    Col(UiCol),
}

struct UiRow {
    cols: Vec<UiCol>,
    span: bool,
}

struct Line {
    text: String,
    span: bool,
    hidden: bool,
}

struct Ui {
    width: usize,
    wrap: bool,
    rows: Vec<UiRow>,
}

const TOP: usize = 0;
const RIGHT: usize = 1;
const BOTTOM: usize = 2;
const LEFT: usize = 3;

fn spaces(n: i64) -> String {
    " ".repeat(usize::try_from(n).unwrap_or(0))
}

/// `col.width`, where 0 is no width.
fn set_width(c: &UiCol) -> Option<i64> {
    c.width.filter(|w| *w != 0)
}

impl Ui {
    /// `ui.div(...args)`; the index of the row it added last.
    fn div(&mut self, args: Vec<UiArg>) -> usize {
        if args.is_empty() {
            self.div(vec![UiArg::Str(String::new())]);
        }
        if self.wrap && args.len() == 1 {
            if let UiArg::Str(s) = &args[0] {
                if s.contains(['\t', '\n']) {
                    let s = s.clone();
                    return self.layout_dsl(&s);
                }
            }
        }
        let cols = args.into_iter().map(|a| match a {
            UiArg::Str(text) => UiCol { padding: Some(measure_padding(&text)), text, width: None, right: false },
            UiArg::Col(c) => c,
        }).collect();
        self.rows.push(UiRow { cols, span: false });
        self.rows.len() - 1
    }

    fn layout_dsl(&mut self, s: &str) -> usize {
        let rows: Vec<Vec<&str>> = s.split('\n').map(|r| r.split('\t').collect()).collect();
        let mut left = 0i64;
        for cols in &rows {
            let w = string_width(cols[0]) as i64;
            if cols.len() > 1 && w > left {
                left = (self.width as i64 / 2).min(w);
            }
        }
        for cols in &rows {
            let n = cols.len();
            let args = cols.iter().enumerate().map(|(i, r)| UiArg::Col(UiCol {
                text: js::trim(r).to_string(),
                padding: Some(measure_padding(r)),
                width: (i == 0 && n > 1).then_some(left),
                right: false,
            })).collect();
            self.div(args);
        }
        self.rows.len() - 1
    }

    fn render(&mut self) -> String {
        let mut lines: Vec<Line> = Vec::new();
        let rows = std::mem::take(&mut self.rows);
        for row in &rows {
            self.row_to_string(row, &mut lines);
        }
        lines.into_iter().filter(|l| !l.hidden).map(|l| l.text).collect::<Vec<_>>().join("\n")
    }

    fn row_to_string(&self, row: &UiRow, lines: &mut Vec<Line>) {
        let widths = self.column_widths(row);
        for (r, rrow) in self.rasterize(row, &widths).into_iter().enumerate() {
            let mut s = String::new();
            for (c, col) in rrow.iter().enumerate() {
                let width = widths[c];
                let wrap_width = negate_padding(&row.cols[c], width);
                let mut ts = col.clone();
                let w = string_width(col) as i64;
                if wrap_width > w {
                    ts.push_str(&spaces(wrap_width - w));
                }
                if row.cols[c].right && self.wrap {
                    ts = align_right(&ts, wrap_width);
                    let w = string_width(&ts) as i64;
                    if w < wrap_width {
                        ts.push_str(&spaces(width - w - 1));
                    }
                }
                let padding = row.cols[c].padding.unwrap_or([0; 4]);
                if padding[LEFT] != 0 {
                    s.push_str(&spaces(padding[LEFT]));
                }
                s.push_str(&ts);
                if padding[RIGHT] != 0 {
                    s.push_str(&spaces(padding[RIGHT]));
                }
                if r == 0 {
                    if let Some(prev) = lines.last_mut() {
                        s = self.render_inline(s, prev);
                    }
                }
            }
            lines.push(Line { text: s.trim_end_matches(' ').to_string(), span: row.span, hidden: false });
        }
    }

    fn render_inline(&self, source: String, prev: &mut Line) -> String {
        let leading = source.len() - source.trim_start_matches(' ').len();
        let target = prev.text.clone();
        let target_width = string_width(trim_end(&target));
        if !prev.span {
            return source;
        }
        if !self.wrap {
            prev.hidden = true;
            return target + &source;
        }
        if leading < target_width {
            return source;
        }
        prev.hidden = true;
        format!("{}{}{}", trim_end(&target), " ".repeat(leading - target_width), trim_start(&source))
    }

    fn rasterize(&self, row: &UiRow, widths: &[i64]) -> Vec<Vec<String>> {
        let mut rrows: Vec<Vec<String>> = Vec::new();
        for (c, col) in row.cols.iter().enumerate() {
            let mut wrapped: Vec<String> = if self.wrap {
                wrap_ansi(&col.text, negate_padding(col, widths[c])).split('\n').map(str::to_string).collect()
            } else {
                col.text.split('\n').map(str::to_string).collect()
            };
            if let Some(p) = col.padding {
                for _ in 0..p[TOP].max(0) {
                    wrapped.insert(0, String::new());
                }
                for _ in 0..p[BOTTOM].max(0) {
                    wrapped.push(String::new());
                }
            }
            for (r, s) in wrapped.into_iter().enumerate() {
                if rrows.len() <= r {
                    rrows.push(Vec::new());
                }
                let rrow = &mut rrows[r];
                while rrow.len() < c {
                    rrow.push(String::new());
                }
                rrow.push(s);
            }
        }
        rrows
    }

    fn column_widths(&self, row: &UiRow) -> Vec<i64> {
        if !self.wrap {
            return row.cols.iter().map(|c| set_width(c).unwrap_or_else(|| string_width(&c.text) as i64)).collect();
        }
        let mut unset = row.cols.len() as i64;
        let mut remaining = self.width as i64;
        let widths: Vec<Option<i64>> = row.cols.iter().map(|c| {
            let w = set_width(c);
            if let Some(w) = w {
                unset -= 1;
                remaining -= w;
            }
            w
        }).collect();
        let unset_width = if unset != 0 { remaining.div_euclid(unset) } else { 0 };
        widths.iter().zip(&row.cols).map(|(w, c)| match w {
            Some(w) => *w,
            None => {
                let p = c.padding.unwrap_or([0; 4]);
                unset_width.max(1 + p[LEFT] + p[RIGHT])
            }
        }).collect()
    }
}

/// `[0, trailing whitespace, 0, leading whitespace]` (in UTF-16 units: all
/// JavaScript whitespace is in the BMP).
fn measure_padding(s: &str) -> [i64; 4] {
    let trailing = s.chars().rev().take_while(|c| js::is_space(*c)).count();
    let leading = s.chars().take_while(|c| js::is_space(*c)).count();
    [0, trailing as i64, 0, leading as i64]
}

fn negate_padding(col: &UiCol, width: i64) -> i64 {
    match col.padding {
        Some(p) => width - (p[LEFT] + p[RIGHT]),
        None => width,
    }
}

fn align_right(s: &str, width: i64) -> String {
    let s = js::trim(s);
    let w = string_width(s) as i64;
    if w < width { format!("{}{s}", spaces(width - w)) } else { s.to_string() }
}

// ─────────────────────────────── wrap-ansi ───────────────────────────────

/// `wrapAnsi(text, columns, { hard: true })`.
fn wrap_ansi(text: &str, columns: i64) -> String {
    let text = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(text).replace("\r\n", "\n");
    text.split('\n').map(|line| wrap_line(line, columns)).collect::<Vec<_>>().join("\n")
}

fn wrap_line(s: &str, columns: i64) -> String {
    if js::trim(s).is_empty() {
        return String::new();
    }
    let words: Vec<&str> = s.split(' ').collect();
    let lengths: Vec<i64> = words.iter().map(|w| string_width(w) as i64).collect();
    let mut rows: Vec<String> = vec![String::new()];
    for (index, word) in words.iter().enumerate() {
        let last = rows.last_mut().expect("a row");
        *last = trim_start(last).to_string();
        let mut row_length = string_width(last) as i64;
        if index != 0 && row_length > 0 {
            last.push(' ');
            row_length += 1;
        }
        let len = lengths[index];
        if len > columns {
            let remaining = columns - row_length;
            let this_line = 1.0 + ((len - remaining - 1) as f64 / columns as f64).floor();
            let next_line = ((len - 1) as f64 / columns as f64).floor();
            if next_line < this_line {
                rows.push(String::new());
            }
            wrap_word(&mut rows, word, columns);
            continue;
        }
        if row_length + len > columns && row_length > 0 && len > 0 {
            rows.push(String::new());
        }
        rows.last_mut().expect("a row").push_str(word);
    }
    rows.iter().map(|r| trim_spaces_right(r)).collect::<Vec<_>>().join("\n")
}

fn wrap_word(rows: &mut Vec<String>, word: &str, columns: i64) {
    let chars: Vec<char> = word.chars().collect();
    let mut visible = string_width(rows.last().expect("a row")) as i64;
    for (index, ch) in chars.iter().enumerate() {
        let len = string_width(ch.encode_utf8(&mut [0; 4])) as i64;
        if visible + len <= columns {
            rows.last_mut().expect("a row").push(*ch);
        } else {
            rows.push(ch.to_string());
            visible = 0;
        }
        visible += len;
        if visible == columns && index < chars.len() - 1 {
            rows.push(String::new());
            visible = 0;
        }
    }
    if visible == 0 && !rows.last().expect("a row").is_empty() && rows.len() > 1 {
        let last = rows.pop().expect("a row");
        rows.last_mut().expect("a row").push_str(&last);
    }
}

fn trim_spaces_right(s: &str) -> String {
    let words: Vec<&str> = s.split(' ').collect();
    let mut last = words.len();
    while last > 0 {
        if string_width(words[last - 1]) > 0 {
            break;
        }
        last -= 1;
    }
    if last == words.len() {
        return s.to_string();
    }
    words[..last].join(" ") + &words[last..].concat()
}

// ─────────────────────────────── string-width ───────────────────────────────

fn in_ranges(ranges: &[(u32, u32)], c: u32) -> bool {
    ranges.binary_search_by(|&(a, b)| if c < a { std::cmp::Ordering::Greater } else if c > b { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal }).is_ok()
}

fn emoji(segment: &str) -> bool {
    static RE: std::sync::OnceLock<Option<regress::Regex>> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regress::Regex::with_flags(EMOJI_REGEX, regress::Flags::default()).ok());
    let units: Vec<u16> = segment.encode_utf16().collect();
    re.as_ref().is_some_and(|re| re.find_from_ucs2(&units, 0).next().is_some())
}

/// The width string-width gives one grapheme cluster.
fn segment_width(g: &str) -> usize {
    let mut chars = g.chars();
    let Some(first) = chars.next() else { return 0 };
    let c = first as u32;
    if c <= 0x1F || (0x7F..=0x9F).contains(&c) || (0x200B..=0x200F).contains(&c) || c == 0xFEFF {
        return 0;
    }
    if (0x300..=0x36F).contains(&c) || (0x1AB0..=0x1AFF).contains(&c) || (0x1DC0..=0x1DFF).contains(&c) || (0x20D0..=0x20FF).contains(&c) || (0xFE20..=0xFE2F).contains(&c) {
        return 0;
    }
    if (0xFE00..=0xFE0F).contains(&c) {
        return 0;
    }
    if chars.next().is_none() && in_ranges(DEFAULT_IGNORABLE, c) {
        return 0;
    }
    if emoji(g) {
        return 2;
    }
    if in_ranges(WIDE, c) { 2 } else { 1 }
}

/// string-width 7 (`ambiguousIsNarrow`), for text without ANSI escapes.
pub fn string_width(s: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    if s.bytes().all(|b| b.is_ascii()) {
        return s.bytes().filter(|b| (0x20..0x7F).contains(b)).count();
    }
    thread_local! {
        static WIDTHS: std::cell::RefCell<std::collections::HashMap<String, usize>> = Default::default();
    }
    s.graphemes(true).map(|g| {
        WIDTHS.with(|w| {
            if let Some(n) = w.borrow().get(g) {
                return *n;
            }
            let n = segment_width(g);
            w.borrow_mut().insert(g.to_string(), n);
            n
        })
    }).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_as_string_width() {
        for (s, w) in [("abc", 3), ("", 0), ("見積", 4), ("1️⃣", 2), ("ℹ️", 2), ("ℹ", 2), ("—", 1), ("…", 1), ("✅", 2), ("👨‍👩‍👧", 2), ("é", 1), ("e\u{301}", 1), ("\u{200B}", 0), ("स्ट्रिंग", 2)] {
            assert_eq!(string_width(s), w, "{s:?}");
        }
    }

    #[test]
    fn locales_as_y18n_finds_them() {
        assert_eq!(guessed_locale("ja_JP.UTF-8"), "ja_JP");
        assert_eq!(guessed_locale("de:en"), "de");
        assert_eq!(guessed_locale("ja.x\ny"), "ja\ny");
        let name = |l: &str| locale_file(l).map(|f| f.name);
        assert_eq!(name("ja_JP"), Some("ja"));
        assert_eq!(name("pt_BR"), Some("pt_BR"));
        assert_eq!(name("zh_HK"), None);
        assert_eq!(name("uk"), None);
        assert_eq!(name("en_US"), Some("en"));
        assert_eq!(name("C"), None);
        assert_eq!(name("../locales/de"), Some("de"));
        assert_eq!(name("../../x/ja"), None);
        assert_eq!(name("ja\ny"), None);
        assert_eq!(name("ja_x\ny"), Some("ja"));
    }

    #[test]
    fn format_as_util_format() {
        assert_eq!(format("a %s b %s", &["1".into(), "2".into()]), "a 1 b 2");
        assert_eq!(format("a %s", &["1".into(), "2".into()]), "a 1 2");
        assert_eq!(format("a %s %s", &["1".into()]), "a 1 %s");
        assert_eq!(format("100%%", &[]), "100%%");
        assert_eq!(format("100%% %s", &["x".into()]), "100% x");
    }
}
