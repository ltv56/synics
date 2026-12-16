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

pub const WIDTH: f32 = 348.0;
const PAD: f32 = 14.0;
const GAP: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Step(i64),
    Reset,
}

impl Button {
    pub const STEPS: [i64; 4] = [-500, -100, 100, 500];

    pub fn command(self) -> Command {
        match self {
            Button::Step(ms) => Command::Nudge(ms),
            Button::Reset => Command::ResetManual,
        }
    }

    pub fn label(self) -> String {
        match self {
            Button::Step(ms) => format!(
                "{}{:.1}",
                if ms < 0 { '−' } else { '+' },
                ms.abs() as f64 / 1000.0
            ),
            Button::Reset => "Reset".into(),
        }
    }
}

/// Positions for one frame. `show_peek` and `show_auto` say which optional rows exist.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub card1: Rect,
    pub art: Rect,
    pub title: Rect,
    pub subtitle: Rect,
    pub chip: Rect,
    pub peek: Option<Rect>,
    pub peek_line: Rect,
    pub peek_next: Rect,
    pub card2: Rect,
    pub auto_row: Option<Rect>,
    pub number: Rect,
    pub words: Rect,
    pub steps: [Rect; 4],
    pub foot: Rect,
    pub reset: Rect,
    pub hint: Rect,
    pub height: f32,
}

pub fn layout(show_peek: bool, show_auto: bool) -> Layout {
    let inner_l = GAP + PAD;
    let inner_r = WIDTH - GAP - PAD;
    let card_l = GAP;
    let card_r = WIDTH - GAP;

    let top = GAP;
    let now_t = top + PAD;
    let now_b = now_t + 46.0;
    let peek_t = now_b + 12.0;
    let peek_b = peek_t + 56.0;
    let card1_b = if show_peek { peek_b } else { now_b } + PAD;
    let peek = show_peek.then(|| Rect::new(inner_l, peek_t, inner_r, peek_b));

    let card2_t = card1_b + GAP;
    let mut y = card2_t + PAD;
    let auto_row = show_auto.then(|| Rect::new(inner_l, y, inner_r, y + 24.0));
    if show_auto {
        y += 24.0 + 12.0;
    }
    let number = Rect::new(inner_l, y, inner_r, y + 44.0);
    let words = Rect::new(inner_l, y + 44.0, inner_r, y + 62.0);
    y += 62.0 + 12.0;
    let gap = 8.0;
    let bw = (inner_r - inner_l - 3.0 * gap) / 4.0;
    let steps = std::array::from_fn(|i| {
        let l = inner_l + i as f32 * (bw + gap);
        Rect::new(l, y, l + bw, y + 36.0)
    });
    y += 36.0 + 12.0;
    let foot = Rect::new(inner_l, y, inner_r, y + 34.0);
    let reset = Rect::new(inner_r - 64.0, y + 2.0, inner_r, y + 32.0);
    let card2_b = foot.b + PAD;

    let hint = Rect::new(card_l, card2_b + GAP, card_r, card2_b + GAP + 18.0);

    Layout {
        card1: Rect::new(card_l, top, card_r, card1_b),
        art: Rect::new(inner_l, now_t, inner_l + 46.0, now_b),
        title: Rect::new(inner_l + 58.0, now_t + 2.0, inner_r - 84.0, now_t + 22.0),
        subtitle: Rect::new(inner_l + 58.0, now_t + 24.0, inner_r - 84.0, now_t + 42.0),
        chip: Rect::new(inner_r - 76.0, now_t + 12.0, inner_r, now_t + 34.0),
        peek,
        peek_line: Rect::new(inner_l + 14.0, peek_t + 9.0, inner_r - 14.0, peek_t + 31.0),
        peek_next: Rect::new(inner_l + 14.0, peek_t + 31.0, inner_r - 14.0, peek_t + 49.0),
        card2: Rect::new(card_l, card2_t, card_r, card2_b),
        auto_row,
        number,
        words,
        steps,
        foot,
        reset,
        hint,
        height: hint.b + GAP,
    }
}

impl Layout {
    /// The button under a point (DIPs). Nothing is hit while the buttons are off.
    pub fn hit(&self, x: f32, y: f32, enabled: bool) -> Option<Button> {
        if !enabled {
            return None;
        }
        if self.reset.contains(x, y) {
            return Some(Button::Reset);
        }
        self.steps
            .iter()
            .zip(Button::STEPS)
            .find(|(rect, _)| rect.contains(x, y))
            .map(|(_, ms)| Button::Step(ms))
    }

    pub fn button_rect(&self, button: Button) -> Rect {
        match button {
            Button::Reset => self.reset,
            Button::Step(ms) => {
                let i = Button::STEPS.iter().position(|s| *s == ms).unwrap_or(0);
                self.steps[i]
            }
        }
    }
}

/// "+0.3 s", "−1.5 s", "0.0 s"; positive means lyrics earlier.
pub fn signed(ms: i64) -> String {
    let tenths = (ms as f64 / 100.0).round() as i64;
    let sign = match tenths {
        0 => "",
        t if t > 0 => "+",
        _ => "−",
    };
    format!("{sign}{:.1} s", tenths.abs() as f64 / 10.0)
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

/// Everything the window prints, decided from the engine's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    pub title: String,
    pub subtitle: String,
    pub chip: Option<String>,
    pub peek: Option<(String, String)>,
    /// The auto row: a plain part and a highlighted value. `None` hides the row.
    pub auto: Option<(String, String)>,
    pub number: String,
    pub words: String,
    pub enabled: bool,
    pub total: Option<String>,
    pub note: Option<String>,
}

pub fn content(view: &TimingView) -> Content {
    let chip = app_label(&view.app);
    let mut c = Content {
        title: view.title.clone(),
        subtitle: view.artist.clone(),
        chip: Some(chip.clone()),
        peek: None,
        auto: None,
        number: "—".into(),
        words: String::new(),
        enabled: false,
        total: None,
        note: None,
    };
    match view.state {
        TimingState::Nothing => {
            c.title = "Nothing is playing".into();
            c.subtitle.clear();
            c.chip = None;
            c.note = Some("Play a song to adjust its timing.".into());
            return c;
        }
        TimingState::Loading => c.note = Some("Looking for lyrics…".into()),
        TimingState::NoLyrics => c.note = Some("Timing needs lyrics.".into()),
        TimingState::Listening => {
            c.auto = Some((format!("Listening to {chip}…"), String::new()));
            c.note = Some("8 s of sound, then Shazam. Keep the video playing.".into());
        }
        TimingState::Ready => {
            c.enabled = true;
            c.number = signed(view.manual_ms);
            c.words = words(view.manual_ms);
            if view.browser {
                c.auto = Some(match view.auto_ms {
                    Some(auto) => ("Auto-aligned ".into(), words(auto)),
                    None => ("Not aligned yet".into(), String::new()),
                });
                c.total = Some(words(view.total_ms));
            }
        }
    }
    if !view.line.is_empty() {
        c.peek = Some((view.line.clone(), view.next_line.clone()));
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
            line: "Đèn đầu ngõ".into(),
            next_line: "Mưa rơi".into(),
        }
    }

    #[test]
    fn numbers_read_like_the_mock() {
        assert_eq!(signed(300), "+0.3 s");
        assert_eq!(signed(-1_500), "−1.5 s");
        assert_eq!(signed(0), "0.0 s");
        assert_eq!(signed(40), "0.0 s");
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
    fn a_browser_with_a_measurement_shows_auto_and_total() {
        let c = content(&view(TimingState::Ready, "Chrome", true));
        assert!(c.enabled);
        assert_eq!(c.number, "+0.3 s");
        assert_eq!(c.words, "0.3 s earlier");
        assert_eq!(c.auto, Some(("Auto-aligned ".into(), "5.1 s later".into())));
        assert_eq!(c.total.as_deref(), Some("4.8 s later"));
        assert_eq!(c.peek, Some(("Đèn đầu ngõ".into(), "Mưa rơi".into())));
        assert_eq!(c.chip.as_deref(), Some("Chrome"));
    }

    #[test]
    fn a_browser_not_yet_measured_says_so() {
        let mut v = view(TimingState::Ready, "Chrome", true);
        v.auto_ms = None;
        let c = content(&v);
        assert_eq!(c.auto, Some(("Not aligned yet".into(), String::new())));
    }

    #[test]
    fn spotify_has_no_auto_row_and_no_total() {
        let c = content(&view(TimingState::Ready, "Spotify.exe", false));
        assert!(c.enabled);
        assert_eq!((c.auto, c.total), (None, None));
    }

    #[test]
    fn buttons_are_off_until_the_lyrics_are_ready() {
        for state in [
            TimingState::Loading,
            TimingState::NoLyrics,
            TimingState::Listening,
            TimingState::Nothing,
        ] {
            let c = content(&view(state, "Chrome", true));
            assert!(!c.enabled, "{state:?}");
            assert_eq!(c.number, "—", "{state:?}");
            assert!(c.note.is_some(), "{state:?}");
            assert_eq!(c.total, None, "{state:?}");
        }
    }

    #[test]
    fn listening_names_the_browser_and_nothing_playing_has_no_chip() {
        let c = content(&view(TimingState::Listening, "Chrome", true));
        assert_eq!(c.auto, Some(("Listening to Chrome…".into(), String::new())));
        let c = content(&view(TimingState::Nothing, "", false));
        assert_eq!((c.title.as_str(), c.chip), ("Nothing is playing", None));
    }

    #[test]
    fn no_lines_on_the_bar_means_no_preview() {
        let mut v = view(TimingState::Ready, "Spotify.exe", false);
        v.line.clear();
        assert_eq!(content(&v).peek, None);
    }

    #[test]
    fn layout_stacks_without_overlap() {
        for (peek, auto) in [(true, true), (true, false), (false, true), (false, false)] {
            let l = layout(peek, auto);
            assert!(l.card1.b < l.card2.t);
            assert!(l.card2.b < l.hint.t);
            assert!(l.hint.b < l.height);
            assert!(l.steps.windows(2).all(|p| p[0].r < p[1].l));
            assert!(l.steps[3].r <= l.card2.r);
            assert!(l.foot.b < l.card2.b);
            assert_eq!(l.peek.is_some(), peek);
            assert_eq!(l.auto_row.is_some(), auto);
        }
        let with = layout(true, true);
        let without = layout(true, false);
        assert!(with.height > without.height);
    }

    #[test]
    fn a_click_finds_the_button_under_it_only_while_enabled() {
        let l = layout(true, true);
        let at = |r: Rect| ((r.l + r.r) / 2.0, (r.t + r.b) / 2.0);
        let (x, y) = at(l.steps[0]);
        assert_eq!(l.hit(x, y, true), Some(Button::Step(-500)));
        assert_eq!(l.hit(x, y, false), None);
        let (x, y) = at(l.steps[3]);
        assert_eq!(l.hit(x, y, true), Some(Button::Step(500)));
        let (x, y) = at(l.reset);
        assert_eq!(l.hit(x, y, true), Some(Button::Reset));
        // the gap between two step buttons and the big number are not buttons
        let gap_x = (l.steps[0].r + l.steps[1].l) / 2.0;
        assert_eq!(l.hit(gap_x, l.steps[0].t + 5.0, true), None);
        let (x, y) = at(l.number);
        assert_eq!(l.hit(x, y, true), None);
    }

    #[test]
    fn buttons_send_the_commands_they_say() {
        assert_eq!(Button::Step(-100).command(), Command::Nudge(-100));
        assert_eq!(Button::Reset.command(), Command::ResetManual);
        assert_eq!(Button::Step(-500).label(), "−0.5");
        assert_eq!(Button::Step(100).label(), "+0.1");
        let l = layout(true, true);
        assert_eq!(l.button_rect(Button::Step(500)), l.steps[3]);
    }
}
