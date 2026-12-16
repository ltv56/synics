//! What the timing window says and where it puts things. No Win32 here, so it is all testable.

use crate::engine::{Command, TimingState, TimingView};

/// A rectangle in DIPs (device independent pixels, 96 per inch).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl Rect {
    const fn new(l: f32, t: f32, r: f32, b: f32) -> Self {
        Self { l, t, r, b }
    }

    pub fn h(&self) -> f32 {
        self.b - self.t
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }
}

pub const WIDTH: f32 = 360.0;
/// Lyric lines on screen at once.
pub const ROWS: usize = 5;
const SIDE: f32 = 18.0;
const ROW_H: f32 = 34.0;
const CURRENT_H: f32 = 62.0;
const LINES_TOP: f32 = 68.0;
/// The same whichever row is the current one, so the window never jumps.
const LINES_H: f32 = (ROWS - 1) as f32 * ROW_H + CURRENT_H;
const SMALL_STEP: i64 = 100;
const BIG_STEP: i64 = 500;
const MAX_TYPED: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Step(i64),
    Reset,
    More,
    /// A lyric line, by its place in the song.
    Line(usize),
    /// Where a value can be typed.
    Field,
    ListenAgain,
}

impl Button {
    /// `None` for buttons that only change the window.
    pub fn command(self, song: u32) -> Option<Command> {
        match self {
            Button::Step(ms) => Some(Command::Nudge(ms)),
            Button::Reset => Some(Command::ResetManual),
            Button::Line(line) => Some(Command::SyncLine { song, line }),
            Button::ListenAgain => Some(Command::ListenAgain),
            Button::More | Button::Field => None,
        }
    }

    /// Whether holding the button down keeps doing it.
    pub fn repeats(self) -> bool {
        matches!(self, Button::Step(_))
    }

    pub fn label(self) -> String {
        match self {
            Button::Step(ms) if ms.abs() == SMALL_STEP => (if ms < 0 { "−" } else { "+" }).into(),
            Button::Step(ms) => format!(
                "{}{:.1}",
                if ms < 0 { '−' } else { '+' },
                ms.abs() as f64 / 1000.0
            ),
            Button::Reset => "Reset".into(),
            Button::More => "•••".into(),
            Button::Line(_) | Button::Field => String::new(),
            Button::ListenAgain => "Listen again".into(),
        }
    }
}

/// Positions for one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub art: Rect,
    pub title: Rect,
    pub subtitle: Rect,
    /// The area the lyric rows live in.
    pub lines: Rect,
    pub rows: [Rect; ROWS],
    pub minus: Rect,
    pub value: Rect,
    pub plus: Rect,
    pub reset: Rect,
    pub more: Rect,
    /// Where the pill row sits; a note goes here while the buttons are off.
    pub foot: Rect,
    pub drawer: Option<Drawer>,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drawer {
    pub rule: Rect,
    pub auto: Rect,
    pub listen: Rect,
    pub total: Rect,
    pub big: Rect,
    pub big_minus: Rect,
    pub big_plus: Rect,
    pub typed: Rect,
    pub field: Rect,
    pub hint: Rect,
}

/// `open` shows the drawer; `current_row` is the row that gets the tall slot.
pub fn layout(open: bool, current_row: Option<usize>) -> Layout {
    let right = WIDTH - SIDE;
    let mut y = LINES_TOP;
    let rows = std::array::from_fn(|i| {
        let h = if current_row == Some(i) {
            CURRENT_H
        } else {
            ROW_H
        };
        let row = Rect::new(SIDE, y, right, y + h);
        y += h;
        row
    });
    let lines = Rect::new(SIDE, LINES_TOP, right, LINES_TOP + LINES_H);
    let t = lines.b + 10.0;
    let foot = Rect::new(SIDE, t, right, t + 36.0);
    let drawer = open.then(|| {
        let rule = Rect::new(0.0, foot.b + 14.0, WIDTH, foot.b + 15.0);
        let row = |i: f32| {
            let t = rule.b + 8.0 + i * 34.0;
            Rect::new(SIDE, t, right, t + 30.0)
        };
        let big = row(2.0);
        let chip = |r: f32| Rect::new(r - 52.0, big.t + 3.0, r, big.b - 3.0);
        let typed = row(3.0);
        let auto = row(0.0);
        Drawer {
            rule,
            auto,
            listen: Rect::new(right - 92.0, auto.t + 3.0, right, auto.b - 3.0),
            total: row(1.0),
            big,
            big_minus: chip(right - 58.0),
            big_plus: chip(right),
            typed,
            field: Rect::new(right - 78.0, typed.t + 3.0, right, typed.b - 3.0),
            hint: Rect::new(SIDE, typed.b + 6.0, right, typed.b + 24.0),
        }
    });
    let height = drawer.as_ref().map_or(foot.b + 18.0, |d| d.hint.b + 14.0);
    Layout {
        art: Rect::new(SIDE, 16.0, SIDE + 64.0, 52.0),
        title: Rect::new(SIDE + 76.0, 14.0, right, 34.0),
        subtitle: Rect::new(SIDE + 76.0, 34.0, right, 52.0),
        lines,
        rows,
        minus: Rect::new(SIDE, t, SIDE + 40.0, t + 36.0),
        value: Rect::new(SIDE + 40.0, t, SIDE + 150.0, t + 36.0),
        plus: Rect::new(SIDE + 150.0, t, SIDE + 190.0, t + 36.0),
        reset: Rect::new(right - 108.0, t + 3.0, right - 52.0, t + 33.0),
        more: Rect::new(right - 44.0, t + 3.0, right, t + 33.0),
        foot,
        drawer,
        height,
    }
}

impl Layout {
    /// The button under a point (DIPs). Nothing is hit while the buttons are off.
    pub fn hit(&self, x: f32, y: f32, c: &Content) -> Option<Button> {
        if !c.enabled {
            return None;
        }
        // a line can only be heard while the song plays
        let lines = self.rows.into_iter().zip(&c.rows);
        let lines = lines
            .filter(|_| c.playing)
            .map(|(rect, row)| (rect, Button::Line(row.index)));
        self.buttons()
            .into_iter()
            .filter(|(_, button)| c.can_listen || *button != Button::ListenAgain)
            .chain(lines)
            .find(|(rect, _)| rect.contains(x, y))
            .map(|(_, button)| button)
    }

    /// Every fixed button on screen with its place.
    pub fn buttons(&self) -> Vec<(Rect, Button)> {
        let mut all = vec![
            (self.minus, Button::Step(-SMALL_STEP)),
            (self.plus, Button::Step(SMALL_STEP)),
            (self.reset, Button::Reset),
            (self.more, Button::More),
        ];
        if let Some(d) = &self.drawer {
            all.push((d.big_minus, Button::Step(-BIG_STEP)));
            all.push((d.big_plus, Button::Step(BIG_STEP)));
            all.push((d.field, Button::Field));
            all.push((d.listen, Button::ListenAgain));
        }
        all
    }
}

/// Adds a typed character to the value being entered; `\u{8}` rubs one out.
pub fn type_key(text: &mut String, key: char) {
    match key {
        '\u{8}' => {
            text.pop();
        }
        _ if text.len() >= MAX_TYPED => {}
        '0'..='9' => text.push(key),
        '.' | ',' if !text.contains('.') => text.push('.'),
        '-' if text.is_empty() => text.push(key),
        _ => {}
    }
}

/// The typed seconds as a shift in ms.
pub fn parse_seconds(text: &str) -> Option<i64> {
    let seconds: f64 = text.parse().ok()?;
    seconds
        .is_finite()
        .then(|| (seconds * 1000.0).round() as i64)
}

/// "On time", "0.3 s earlier", "5.1 s later".
pub fn words(ms: i64) -> String {
    let tenths = (ms as f64 / 100.0).round() as i64;
    match tenths {
        0 => "On time".into(),
        t => format!(
            "{:.1} s {}",
            t.abs() as f64 / 10.0,
            if t > 0 { "earlier" } else { "later" }
        ),
    }
}

/// A short name for the player, from its app id: "Spotify.exe" -> "Spotify".
pub fn app_label(app: &str) -> String {
    // app ids carry install hashes and package names, so match on the app's own word
    const NAMES: [(&str, &str); 9] = [
        ("chrome", "Chrome"),
        ("edge", "Edge"),
        ("vivaldi", "Vivaldi"),
        ("brave", "Brave"),
        ("opera", "Opera"),
        ("firefox", "Firefox"),
        ("spotify", "Spotify"),
        ("zunemusic", "Media Player"),
        ("vlc", "VLC"),
    ];
    let id = app.to_lowercase();
    if let Some((_, name)) = NAMES.iter().find(|(key, _)| id.contains(key)) {
        return (*name).into();
    }
    // unknown ids may be a path to the exe
    let file = app.rsplit('\\').next().unwrap_or(app);
    let stem = file.strip_suffix(".exe").unwrap_or(file);
    let mut chars = stem.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Place in the song's lines.
    pub index: usize,
    pub text: String,
    pub current: bool,
}

/// Everything the window prints, decided from the engine's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    pub title: String,
    pub subtitle: String,
    pub rows: Vec<Row>,
    pub enabled: bool,
    pub playing: bool,
    pub song: u32,
    /// The hand shift, in words.
    pub words: String,
    /// The hand shift in seconds, as the typing field shows it.
    pub value: String,
    /// The auto row: a plain part and a highlighted value. `None` hides the row.
    pub auto: Option<(String, String)>,
    pub total: Option<String>,
    pub can_listen: bool,
    pub note: Option<String>,
}

/// The lines around the sung one, keeping it in the middle where the song allows.
fn rows(lines: &[String], current: Option<usize>) -> Vec<Row> {
    let start = current
        .unwrap_or(0)
        .saturating_sub(ROWS / 2)
        .min(lines.len().saturating_sub(ROWS));
    let shown = lines.iter().enumerate().skip(start).take(ROWS);
    shown
        .map(|(i, text)| Row {
            index: i,
            text: text.clone(),
            current: current == Some(i),
        })
        .collect()
}

pub fn content(view: &TimingView) -> Content {
    let player = app_label(&view.app);
    let subtitle = match view.artist.as_str() {
        "" => player.clone(),
        artist => format!("{artist} · {player}"),
    };
    let mut c = Content {
        title: view.title.clone(),
        subtitle,
        rows: rows(&view.lines, view.current),
        enabled: false,
        playing: view.playing,
        song: view.song,
        words: String::new(),
        value: format!("{:.1}", view.manual_ms as f64 / 1000.0),
        auto: None,
        total: None,
        can_listen: false,
        note: None,
    };
    match view.state {
        TimingState::Nothing => {
            c.title = "Nothing is playing".into();
            c.subtitle.clear();
            c.note = Some("Play a song to adjust its timing.".into());
        }
        TimingState::Loading => c.note = Some("Looking for lyrics…".into()),
        TimingState::NoLyrics => c.note = Some("Timing needs lyrics.".into()),
        TimingState::Listening => {
            c.note = Some(format!("Listening to {player}… keep the video playing."));
        }
        TimingState::Ready => {
            c.enabled = true;
            c.words = words(view.manual_ms);
            if view.browser {
                c.can_listen = true;
                let (plain, missing) = match view.listen_failed {
                    true => ("Not heard, still ", "Could not hear it"),
                    false => ("Auto-aligned ", "Not aligned yet"),
                };
                c.auto = Some(match view.auto_ms {
                    Some(auto) => (plain.into(), words(auto)),
                    None => (missing.into(), String::new()),
                });
            }
            c.total = Some(words(view.total_ms));
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: TimingState, app: &str, browser: bool) -> TimingView {
        TimingView {
            state,
            title: "Có hẹn với thanh xuân".into(),
            artist: "MONSTAR".into(),
            app: app.into(),
            browser,
            auto_ms: Some(-5_100),
            manual_ms: 300,
            total_ms: -4_800,
            lines: (0..8).map(|i| format!("line {i}")).collect(),
            current: Some(3),
            song: 7,
            playing: true,
            art: None,
            listen_failed: false,
        }
    }

    fn middle(r: Rect) -> (f32, f32) {
        ((r.l + r.r) / 2.0, (r.t + r.b) / 2.0)
    }

    #[test]
    fn numbers_read_like_the_mock() {
        assert_eq!(words(300), "0.3 s earlier");
        assert_eq!(words(-5_100), "5.1 s later");
        assert_eq!(words(0), "On time");
        assert_eq!(words(-4_800), "4.8 s later");
    }

    #[test]
    fn app_names_are_short_and_capitalised() {
        assert_eq!(app_label("Spotify.exe"), "Spotify");
        assert_eq!(app_label("Chrome"), "Chrome");
        assert_eq!(app_label("MSEdge"), "Edge");
        assert_eq!(app_label("firefox"), "Firefox");
        assert_eq!(app_label(""), "");
    }

    #[test]
    fn long_app_ids_are_named_after_the_app() {
        let cases = [
            ("Vivaldi.5CZH33F33QDP272R473F2GKJ5A", "Vivaldi"),
            ("Chrome.UserData.Profile1", "Chrome"),
            ("Mozilla.Firefox_n80bbvh6b1yt2!App", "Firefox"),
            ("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "Spotify"),
            (
                "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
                "Media Player",
            ),
            (r"{6D809377-6AF0}\VideoLAN\VLC\vlc.exe", "VLC"),
            (r"{7C5A40EF-A0FB}\K-Lite\mpc-hc64.exe", "Mpc-hc64"),
        ];
        for (id, name) in cases {
            assert_eq!(app_label(id), name, "{id}");
        }
    }

    #[test]
    fn typing_keeps_only_what_a_number_needs() {
        let typed = |keys: &str| {
            let mut text = String::new();
            keys.chars().for_each(|k| type_key(&mut text, k));
            text
        };
        assert_eq!(typed("-1,5"), "-1.5");
        assert_eq!(typed("1a.2.3-"), "1.23");
        assert_eq!(typed("12\u{8}"), "1");
        assert_eq!(typed("\u{8}"), "");
        assert_eq!(typed("123456789"), "123456");
    }

    #[test]
    fn typed_seconds_become_milliseconds() {
        assert_eq!(parse_seconds("0.3"), Some(300));
        assert_eq!(parse_seconds("-1.55"), Some(-1_550));
        assert_eq!(parse_seconds("2"), Some(2_000));
        assert_eq!(parse_seconds(""), None);
        assert_eq!(parse_seconds("-"), None);
        assert_eq!(parse_seconds("."), None);
    }

    #[test]
    fn five_lines_keep_the_sung_one_in_the_middle() {
        let lines: Vec<String> = (0..8).map(|i| i.to_string()).collect();
        let shown = |current| {
            let rows = rows(&lines, current);
            let texts: String = rows.iter().map(|r| r.text.as_str()).collect();
            (texts, rows.iter().position(|r| r.current))
        };
        assert_eq!(shown(Some(3)), ("12345".into(), Some(2)));
        assert_eq!(shown(None), ("01234".into(), None));
        assert_eq!(shown(Some(0)), ("01234".into(), Some(0)));
        assert_eq!(shown(Some(7)), ("34567".into(), Some(4)));
        assert_eq!(rows(&lines[..2], Some(1)).len(), 2);
        assert!(rows(&[], None).is_empty());
    }

    #[test]
    fn a_browser_shows_auto_and_total_and_spotify_only_total() {
        let c = content(&view(TimingState::Ready, "Chrome", true));
        assert!(c.enabled);
        assert_eq!(c.words, "0.3 s earlier");
        assert_eq!(c.auto, Some(("Auto-aligned ".into(), "5.1 s later".into())));
        assert_eq!(c.total.as_deref(), Some("4.8 s later"));
        assert_eq!(c.subtitle, "MONSTAR · Chrome");
        let c = content(&view(TimingState::Ready, "Spotify.exe", false));
        assert_eq!(c.auto, None);
        assert!(c.total.is_some());
    }

    #[test]
    fn a_browser_not_yet_measured_says_so() {
        let mut v = view(TimingState::Ready, "Chrome", true);
        v.auto_ms = None;
        let c = content(&v);
        assert_eq!(c.auto, Some(("Not aligned yet".into(), String::new())));
    }

    #[test]
    fn only_a_browser_can_listen_again_and_a_failure_is_said() {
        let mut v = view(TimingState::Ready, "Chrome", true);
        let l = layout(true, Some(2));
        let (x, y) = middle(l.drawer.as_ref().expect("open").listen);
        assert_eq!(l.hit(x, y, &content(&v)), Some(Button::ListenAgain));
        let spotify = content(&view(TimingState::Ready, "Spotify.exe", false));
        assert_eq!(l.hit(x, y, &spotify), None);
        v.listen_failed = true;
        let auto = content(&v).auto.expect("a browser row");
        assert_eq!(auto, ("Not heard, still ".into(), "5.1 s later".into()));
    }

    #[test]
    fn buttons_are_off_until_the_lyrics_are_ready_and_a_note_says_why() {
        for state in [
            TimingState::Loading,
            TimingState::NoLyrics,
            TimingState::Listening,
            TimingState::Nothing,
        ] {
            let c = content(&view(state, "Chrome", true));
            assert!(!c.enabled, "{state:?}");
            assert!(c.note.is_some(), "{state:?}");
            assert_eq!(c.total, None, "{state:?}");
        }
        let c = content(&view(TimingState::Nothing, "", false));
        assert_eq!(
            (c.title.as_str(), c.subtitle.as_str()),
            ("Nothing is playing", "")
        );
    }

    #[test]
    fn layout_keeps_one_height_and_opens_downwards() {
        let closed = layout(false, Some(2));
        assert_eq!(closed.height, layout(false, None).height);
        for row in 0..ROWS {
            let l = layout(false, Some(row));
            assert_eq!(closed.height, l.height);
            assert!(l.rows.windows(2).all(|p| p[0].b <= p[1].t));
            assert!(l.rows[ROWS - 1].b <= l.foot.t);
        }
        let open = layout(true, Some(2));
        assert!(open.height > closed.height);
        let d = open.drawer.expect("open");
        assert!(d.rule.t > open.foot.b);
        assert!(d.big_minus.r < d.big_plus.l && d.big_plus.r <= WIDTH);
        assert!(d.hint.b < open.height);
    }

    #[test]
    fn a_click_finds_the_button_under_it_only_while_enabled() {
        let l = layout(true, Some(2));
        let on = content(&view(TimingState::Ready, "Chrome", true));
        let off = content(&view(TimingState::Listening, "Chrome", true));
        for (rect, button) in l.buttons() {
            let (x, y) = middle(rect);
            assert_eq!(l.hit(x, y, &on), Some(button));
            assert_eq!(l.hit(x, y, &off), None);
        }
        let (x, y) = middle(l.value);
        assert_eq!(l.hit(x, y, &on), None);
        // the five rows show lines 1 to 5 of the song
        let (x, y) = middle(l.rows[4]);
        assert_eq!(l.hit(x, y, &on), Some(Button::Line(5)));
        let mut paused = view(TimingState::Ready, "Chrome", true);
        paused.playing = false;
        assert_eq!(l.hit(x, y, &content(&paused)), None);
        assert_eq!(layout(false, None).buttons().len(), 4);
    }

    #[test]
    fn only_the_step_buttons_repeat_while_held() {
        assert!(Button::Step(-100).repeats());
        assert!(Button::Step(500).repeats());
        assert!(!Button::Reset.repeats());
        assert!(!Button::More.repeats());
        assert!(!Button::Line(1).repeats());
    }

    #[test]
    fn buttons_send_the_commands_they_say() {
        assert_eq!(Button::Step(-100).command(7), Some(Command::Nudge(-100)));
        assert_eq!(Button::Reset.command(7), Some(Command::ResetManual));
        assert_eq!(Button::More.command(7), None);
        let line = Button::Line(4).command(7);
        assert_eq!(line, Some(Command::SyncLine { song: 7, line: 4 }));
        assert_eq!(Button::Step(-100).label(), "−");
        assert_eq!(Button::Step(500).label(), "+0.5");
    }
}
