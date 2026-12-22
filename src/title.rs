//! Turn a player's title and artist into (artist, title) pairs worth looking up.

use crate::lrclib::{fold, same_name};

const MAX_CANDIDATES: usize = 4;
// matched as whole words after folding
const NOISE: &[&str] = &[
    "official",
    "mv",
    "m v",
    "music video",
    "lyrics",
    "lyric video",
    "visualizer",
    "audio",
    "4k",
    "vietsub",
    "karaoke",
    "teaser",
    "performance",
    "album",
    "track no",
    "prod",
    "hour",
];
const VERSION: &[&str] = &[
    "remix",
    "live",
    "acoustic",
    "version",
    "ver",
    "cover",
    "lofi",
    "remake",
    "instrumental",
];
const DASHES: &[&str] = &[" - ", " – ", " — "];

pub fn candidates(title: &str, artist: &str) -> Vec<(String, String)> {
    let title = title.trim();
    let artist = artist.trim();
    let segments = segments(title);
    let mut out = Vec::new();

    let Some(main) = segments.first() else {
        return vec![(artist.to_string(), title.to_string())];
    };
    let channel = first_artist(artist);

    if segments.len() == 1 && main.len() == 1 && main[0] == title {
        push(&mut out, artist, title);
        push(&mut out, &channel, title);
    } else if let [a, b, ..] = main.as_slice() {
        // one side of "A - B" is the artist; a bracket like "(X Remix)" may name the channel too
        let is_channel =
            |part: &str| !channel.is_empty() && same_name(&drop_brackets(part, |_| true), &channel);
        if is_channel(a) {
            push(&mut out, &first_artist(a), b);
            push_co_artists(&mut out, a, b);
        } else if is_channel(b) {
            push(&mut out, &first_artist(b), a);
            push_co_artists(&mut out, b, a);
        } else {
            push(&mut out, &first_artist(a), b);
            push(&mut out, &first_artist(b), a);
        }
        if let Some(next) = segments.get(1) {
            push(&mut out, &channel, &next[0]);
        }
    } else {
        push(&mut out, &channel, &main[0]);
        if let Some(next) = segments.get(1) {
            push(&mut out, &first_artist(&next[0]), &main[0]);
        }
    }

    if let Some((artist, first)) = out.first().cloned() {
        let plain = plain_title(&first);
        if plain != first && !plain.is_empty() && !out.contains(&(artist.clone(), plain.clone())) {
            out.insert(1, (artist, plain));
        }
    }
    out.truncate(MAX_CANDIDATES);
    out
}

/// A remix has its own timing, unlike the recording it was made from.
pub fn is_remix(title: &str) -> bool {
    has_word(title, &["remix"])
}

/// Comparison form of a song name: credits and subtitles dropped, version tags kept.
pub fn match_key(title: &str) -> String {
    let key = fold(&cut_feat(&drop_brackets(title, |inner| {
        !has_word(inner, VERSION)
    })));
    if key.is_empty() { fold(title) } else { key }
}

/// The channel is one of several credited artists; the lyrics may be filed under another.
fn push_co_artists(out: &mut Vec<(String, String)>, credit: &str, title: &str) {
    let title = plain_title(title);
    for name in artists(credit).into_iter().skip(1).take(2) {
        push(out, &name, &title);
    }
}

fn push(out: &mut Vec<(String, String)>, artist: &str, title: &str) {
    let pair = (artist.to_string(), title.to_string());
    if !title.is_empty() && !out.contains(&pair) {
        out.push(pair);
    }
}

/// Split on pipes, then dashes, keeping only the parts that can be a name.
fn segments(title: &str) -> Vec<Vec<String>> {
    // some uploaders type a capital I as the separator
    title
        .replace(" I Official", " | Official")
        .split(['|', '｜'])
        .map(parts)
        .filter(|p| !p.is_empty())
        .collect()
}

fn parts(segment: &str) -> Vec<String> {
    let text = drop_brackets(segment, |inner| {
        has_word(inner, NOISE) || has_word(inner, &["ft", "feat", "from"])
    });
    let text = text
        .split_whitespace()
        .filter(|w| !w.starts_with('#'))
        .collect::<Vec<_>>()
        .join(" ");
    let mut text = text;
    for dash in DASHES {
        text = text.replace(dash, "\n");
    }

    let mut out: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let part = trim_part(&cut_feat(raw));
        // streaming titles end with "- From <film or show>"
        if part.is_empty() || has_word(&part, NOISE) || fold(&part).starts_with("from ") {
            continue;
        }
        match out.last_mut() {
            // "Song - Remix" is one name, not artist and title
            Some(prev) if is_version_tail(&part) => *prev = format!("{prev} - {part}"),
            _ => out.push(part),
        }
    }
    out
}

fn trim_part(part: &str) -> String {
    let part = part.trim();
    // leading track number: "07. Song"
    let part = match part.split_once(". ") {
        Some((n, rest)) if n.len() <= 2 && n.chars().all(|c| c.is_ascii_digit()) => rest,
        _ => part,
    };
    part.trim_matches(|c: char| c.is_whitespace() || "'\"‘’“”".contains(c))
        .to_string()
}

fn is_version_tail(part: &str) -> bool {
    part.split_whitespace().count() <= 3 && has_word(part, VERSION)
}

/// The song name with every bracket and any "- Remix" tail removed: what a catalogue most likely lists.
fn plain_title(title: &str) -> String {
    let mut text = drop_brackets(title, |_| true);
    for dash in DASHES {
        if let Some((head, tail)) = text.rsplit_once(dash)
            && is_version_tail(tail)
        {
            text = head.to_string();
        }
    }
    text.trim_matches(|c: char| !c.is_alphanumeric())
        .to_string()
}

fn has_word(text: &str, words: &[&str]) -> bool {
    let text = format!(" {} ", fold(text));
    words.iter().any(|w| text.contains(&format!(" {w} ")))
}

fn cut_feat(text: &str) -> String {
    text.split_whitespace()
        .take_while(|w| !matches!(w.to_lowercase().as_str(), "ft" | "ft." | "feat" | "feat."))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Remove bracketed groups for which `drop` is true.
fn drop_brackets(text: &str, drop: impl Fn(&str) -> bool) -> String {
    let mut out = String::new();
    let mut group = String::new();
    let mut depth = 0u32;
    for c in text.chars() {
        let opens = "([{（【".contains(c);
        if opens {
            depth += 1;
        }
        if depth == 0 {
            out.push(c);
            continue;
        }
        group.push(c);
        if ")]}）】".contains(c) {
            depth -= 1;
            if depth == 0 {
                if !drop(&group) {
                    out.push_str(&group);
                }
                group.clear();
            }
        }
    }
    out.push_str(&group);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

const CREDIT_SEPARATORS: &[&str] = &[",", "&", " x ", " X ", " và ", " ft ", " ft. ", " feat"];

fn first_artist(artist: &str) -> String {
    let mut name = artist.trim();
    for tail in [" - Topic", "VEVO", " Official"] {
        name = name.strip_suffix(tail).unwrap_or(name).trim();
    }
    let mut end = name.len();
    for sep in CREDIT_SEPARATORS {
        if let Some(i) = name.find(sep) {
            end = end.min(i);
        }
    }
    name[..end].trim().to_string()
}

/// Every name in a credit like "A x B, C".
fn artists(credit: &str) -> Vec<String> {
    let mut names = vec![credit.trim().to_string()];
    for sep in CREDIT_SEPARATORS {
        names = names
            .iter()
            .flat_map(|n| {
                n.split(sep)
                    .map(|p| p.trim().to_string())
                    .collect::<Vec<_>>()
            })
            .collect();
    }
    names.retain(|n| !n.is_empty());
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(title: &str, channel: &str, artist: &str, song: &str) {
        let got = candidates(title, channel);
        assert!(got.len() <= MAX_CANDIDATES, "{got:?}");
        assert!(
            got.iter()
                .any(|(a, t)| fold(a) == fold(artist) && match_key(t) == match_key(song)),
            "{title} / {channel} -> {got:?}"
        );
    }

    #[test]
    fn clean_player_metadata_stays_first() {
        assert_eq!(
            candidates("Nơi Này Có Anh", "Sơn Tùng M-TP"),
            [("Sơn Tùng M-TP".into(), "Nơi Này Có Anh".into())]
        );
    }

    #[test]
    fn strips_video_noise() {
        has(
            "Âm Thầm Bên Em | OFFICIAL MUSIC VIDEO | Sơn Tùng M-TP",
            "Sơn Tùng M-TP Official",
            "Sơn Tùng M-TP",
            "Âm Thầm Bên Em",
        );
        has(
            "Dangrangto - 'thế giới của anh' (Prod. DONAL, Lespace) [Official M/V]",
            "Dangrangto",
            "Dangrangto",
            "thế giới của anh",
        );
        has(
            "hieuthuhai - ngủ một mình ft. negav (prod. by kewtiie) | official mv",
            "HIEUTHUHAI",
            "HIEUTHUHAI",
            "ngủ một mình",
        );
        has(
            "07. Em - Binz (feat. SOOBIN) | Gặp Lại Album",
            "Binz Da Poet",
            "Binz",
            "Em",
        );
        has("Chấm Hết", "ZEXZEX - Topic", "ZEXZEX", "Chấm Hết");
        has(
            "CHẤM HẾT - ZEXZEX ft Dangrangto (Prod. DONAL) I Official MV",
            "WORKAHOLIC$ và 2 người khác",
            "ZEXZEX",
            "Chấm Hết",
        );
    }

    #[test]
    fn finds_the_song_among_pipe_and_dash_parts() {
        has(
            "JACK - J97 | LƯU NIÊN | Album TAM THÁI TỬ - Track No.4",
            "J97",
            "J97",
            "Lưu Niên",
        );
        has(
            "PHÓNG ZÌN ZÌN | Low G x tlinh | OFFICIAL AUDIO",
            "Nhà Hóa Học",
            "Low G",
            "PHÓNG ZÌN ZÌN",
        );
        has(
            "MỘNG YU - AMEE x MCK | Official Music Video (‘MỘNGMEE’ mini album)",
            "ST.319 Entertainment",
            "AMEE",
            "MỘNG YU",
        );
        has(
            "SOOBIN, tlinh - Ai Mà Biết Được ft. Touliver (lyrics)",
            "VieMusic",
            "SOOBIN",
            "Ai Mà Biết Được",
        );
    }

    #[test]
    fn channel_named_in_a_remix_tag_is_not_the_artist() {
        has(
            "She Neva Knows (CM1X REMIX) - JustaTee",
            "CM1X Official",
            "JustaTee",
            "She Neva Knows (CM1X REMIX)",
        );
    }

    #[test]
    fn a_song_name_sharing_a_word_with_the_channel_is_not_the_artist() {
        // "Lẽ" in the song and "Lê" in the channel fold to the same word
        let got = candidates(
            "Yêu Một Người Có Lẽ - Lou Hoàng - Miu Lê | Miu Lê Official",
            "Miu Lê Official",
        );
        assert!(
            got.contains(&("Lou Hoàng".into(), "Yêu Một Người Có Lẽ".into())),
            "{got:?}"
        );
    }

    #[test]
    fn the_other_credited_artists_are_looked_up_too() {
        // the channel is a co-credit, the lyrics may be filed under another one
        let got = candidates(
            "Phép Màu (Đàn Cá Gỗ OST) - Mounter x MAYDAYs, Minh Tốc | Official MV",
            "Mounter",
        );
        assert!(
            got.contains(&("MAYDAYs".into(), "Phép Màu".into())),
            "{got:?}"
        );
    }

    #[test]
    fn a_from_tail_on_a_streaming_title_is_dropped() {
        let got = candidates(
            "Ánh Nắng Của Anh - From “Chờ Em Đến Ngày Mai” Original Motion Picture Soundtrack",
            "Đức Phúc",
        );
        assert!(
            got.contains(&("Đức Phúc".into(), "Ánh Nắng Của Anh".into())),
            "{got:?}"
        );
    }

    #[test]
    fn a_subtitle_bracket_gets_its_own_bracket_free_lookup() {
        let got = candidates(
            "Gói Con Tim Làm Quà (Bò Sữa Bay OST) - Mounter x Nguyễn Hùng | Official MV",
            "Mounter",
        );
        assert!(
            got.contains(&("Mounter".into(), "Gói Con Tim Làm Quà".into())),
            "{got:?}"
        );
        let got = candidates("(xuân): Hư không - Kha | EP tình", "Kha");
        assert!(got.contains(&("Kha".into(), "Hư không".into())), "{got:?}");
    }

    #[test]
    fn version_is_kept_first_then_dropped() {
        let got = candidates("Nơi Này Có Anh - Remix", "Sơn Tùng M-TP");
        assert_eq!(got[0].1, "Nơi Này Có Anh - Remix");
        assert!(got.contains(&("Sơn Tùng M-TP".into(), "Nơi Này Có Anh".into())));
    }

    #[test]
    fn match_key_ignores_credits_but_keeps_versions() {
        assert_eq!(match_key("Em (feat. SOOBIN)"), match_key("Em"));
        assert_eq!(match_key("Anh Yêu Em (我爱你)"), match_key("anh yeu em"));
        assert_ne!(match_key("Em (Remix)"), match_key("Em"));
        assert_ne!(match_key("Em - Live"), match_key("Em"));
    }
}
