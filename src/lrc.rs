use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub time: Duration,
    pub text: String,
}

/// Parse standard and enhanced LRC text into sorted timed lines.
pub fn parse(raw: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw_line in raw.lines() {
        let mut rest = raw_line.trim();
        let mut times = Vec::new();

        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..close];
            if let Some(t) = parse_timestamp(tag) {
                times.push(t);
                rest = &after_open[close + 1..];
            } else {
                break;
            }
        }

        if times.is_empty() {
            continue;
        }

        let text = strip_word_tags(rest).trim().to_string();
        for time in times {
            lines.push(Line {
                time,
                text: text.clone(),
            });
        }
    }
    lines.sort_by_key(|l| l.time);
    lines
}

/// Sanity-check parsed lyrics against track duration:
/// at least 3 non-empty lines, ending neither way past the track nor before 1/3 of it.
pub fn is_valid(lines: &[Line], track_duration: Duration) -> bool {
    let mut count = 0usize;
    let mut last_time = Duration::ZERO;
    for l in lines {
        if !l.text.is_empty() {
            count += 1;
            last_time = l.time;
        }
    }
    if count < 3 {
        return false;
    }
    if !track_duration.is_zero() {
        let min_end = track_duration / 3;
        let max_end = track_duration + Duration::from_secs(5);
        if last_time < min_end || last_time > max_end {
            return false;
        }
    }
    true
}

/// Return (current_line, next_non_empty_line) at playback position `pos`.
pub fn active(lines: &[Line], pos: Duration) -> (Option<&Line>, Option<&Line>) {
    let idx = lines.partition_point(|l| l.time <= pos);
    let current = idx
        .checked_sub(1)
        .and_then(|i| lines.get(i))
        .filter(|l| !l.text.is_empty());
    let next = lines[idx..].iter().find(|l| !l.text.is_empty());
    (current, next)
}

fn parse_timestamp(tag: &str) -> Option<Duration> {
    let (min_s, sec_s) = tag.split_once(':')?;
    if min_s.is_empty() || !min_s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mins: u64 = min_s.parse().ok()?;

    let (whole_s, frac_s) = match sec_s.split_once(['.', ':']) {
        Some((w, f)) => (w, Some(f)),
        None => (sec_s, None),
    };
    if whole_s.is_empty() || !whole_s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let secs: u64 = whole_s.parse().ok()?;
    if secs >= 60 {
        return None;
    }

    let millis = match frac_s {
        None => 0u64,
        Some(f) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            // pad/truncate fractional digits to milliseconds
            let mut m = 0u64;
            let mut scale = 100u64;
            for b in f.bytes().take(3) {
                m += u64::from(b - b'0') * scale;
                scale /= 10;
            }
            m
        }
    };

    let total_secs = mins.checked_mul(60)?.checked_add(secs)?;
    let total_ms = total_secs.checked_mul(1000)?.checked_add(millis)?;
    Some(Duration::from_millis(total_ms))
}

/// Remove inline enhanced-LRC word timestamps like `<00:12.34>`.
fn strip_word_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('>') {
            let inside = &after[..close];
            if parse_timestamp(inside).is_some() {
                rest = &after[close + 1..];
                continue;
            }
        }
        out.push('<');
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn parses_standard_multi_tag_and_word_synced_lrc() {
        let raw = "\
[ar:Sơn Tùng M-TP]
[00:10.50]Em của ngày hôm qua
[00:15.00][01:05.250]Đừng đi nhé em
[00:20.00] <00:20.00>Nơi <00:20.50>này <00:21.10>có anh
[00:25.00]
";
        let lines = parse(raw);
        assert_eq!(
            lines,
            vec![
                Line {
                    time: ms(10_500),
                    text: "Em của ngày hôm qua".into()
                },
                Line {
                    time: ms(15_000),
                    text: "Đừng đi nhé em".into()
                },
                Line {
                    time: ms(20_000),
                    text: "Nơi này có anh".into()
                },
                Line {
                    time: ms(25_000),
                    text: "".into()
                },
                Line {
                    time: ms(65_250),
                    text: "Đừng đi nhé em".into()
                },
            ]
        );
    }

    #[test]
    fn active_returns_current_and_next_skipping_blank_lines() {
        let lines = parse("[00:10.00]Line 1\n[00:20.00]\n[00:30.00]Line 2\n");

        let (cur, next) = active(&lines, ms(5_000));
        assert_eq!(cur, None);
        assert_eq!(next.map(|l| l.text.as_str()), Some("Line 1"));

        let (cur, next) = active(&lines, ms(10_000));
        assert_eq!(cur.map(|l| l.text.as_str()), Some("Line 1"));
        assert_eq!(next.map(|l| l.text.as_str()), Some("Line 2"));

        let (cur, next) = active(&lines, ms(22_000));
        assert_eq!(cur, None);
        assert_eq!(next.map(|l| l.text.as_str()), Some("Line 2"));

        let (cur, next) = active(&lines, ms(40_000));
        assert_eq!(cur.map(|l| l.text.as_str()), Some("Line 2"));
        assert_eq!(next, None);
    }

    #[test]
    fn validates_line_count_and_duration_bounds() {
        let two = parse("[00:10.00]a\n[01:00.00]b\n");
        assert!(!is_valid(&two, Duration::from_secs(120)));

        let too_short = parse("[00:05.00]a\n[00:10.00]b\n[00:20.00]c\n");
        assert!(!is_valid(&too_short, Duration::from_secs(180)));

        let too_long = parse("[00:10.00]a\n[01:00.00]b\n[03:10.00]c\n");
        assert!(!is_valid(&too_long, Duration::from_secs(180)));

        let good = parse("[00:10.00]a\n[01:00.00]b\n[02:50.00]c\n");
        assert!(is_valid(&good, Duration::from_secs(180)));
    }
}
