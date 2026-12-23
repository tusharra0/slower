//! Small text helpers shared by the reports.

/// Replaces control characters, so that commit messages and command output
/// cannot send escape sequences to the terminal.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Columns a character takes in a terminal. Covers the common wide ranges.
fn char_width(c: char) -> usize {
    match c as u32 {
        0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1FAFF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// Cuts `s` to at most `width` columns, marking the cut with "...".
pub fn truncate(s: &str, width: usize) -> String {
    if columns(s) <= width {
        return s.to_string();
    }
    let room = width.saturating_sub(3);
    let mut used = 0;
    let mut out: String = s
        .chars()
        .take_while(|&c| {
            used += char_width(c);
            used <= room
        })
        .collect();
    out.truncate(out.trim_end().len());
    out + &"..."[..width.min(3)]
}

pub fn duration(secs: f64) -> String {
    if secs < 0.01 {
        format!("{:.1} ms", secs * 1000.0)
    } else if secs < 0.9995 {
        format!("{:.0} ms", secs * 1000.0)
    } else if secs < 99.95 {
        format!("{secs:.2} s")
    } else {
        let whole = secs.round() as u64;
        format!("{}m {:02}s", whole / 60, whole % 60)
    }
}

/// `0.421` as "+42%".
pub fn percent(change: f64) -> String {
    let pct = change * 100.0;
    if pct.abs() < 9.95 {
        format!("{pct:+.1}%")
    } else {
        format!("{pct:+.0}%")
    }
}

/// How many times `small` fits in `big`, as "5.2x".
pub fn times(big: f64, small: f64) -> String {
    let ratio = if small > 0.0 { big / small } else { 1.0 };
    if ratio < 1.195 {
        format!("{ratio:.2}x")
    } else if ratio < 9.95 {
        format!("{ratio:.1}x")
    } else {
        format!("{ratio:.0}x")
    }
}

/// "2026-01-18" as "Jan 18", or as "Jan 18, 2026".
pub fn day(date: &str, with_year: bool) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = date.splitn(3, '-');
    let year = parts.next().unwrap_or_default();
    let month = parts.next().and_then(|m| m.parse::<usize>().ok());
    let day = parts.next().and_then(|d| d.parse::<u8>().ok());
    match (month.and_then(|m| MONTHS.get(m.wrapping_sub(1))), day) {
        (Some(month), Some(day)) if with_year => format!("{month} {day}, {year}"),
        (Some(month), Some(day)) => format!("{month} {day}"),
        _ => date.to_string(),
    }
}

/// Breaks a sentence into lines of at most `width` columns, between words.
pub fn wrap(s: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in s.split(' ') {
        let line = lines.last_mut().expect("never empty");
        if line.is_empty() {
            line.push_str(word);
        } else if columns(line) + 1 + columns(word) <= width {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(word.to_string());
        }
    }
    lines
}

pub fn columns(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

pub fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(duration(0.0042), "4.2 ms");
        assert_eq!(duration(0.2034), "203 ms");
        assert_eq!(duration(0.99951), "1.00 s");
        assert_eq!(duration(12.345), "12.35 s");
        assert_eq!(duration(125.0), "2m 05s");
        assert_eq!(percent(1.98), "+198%");
        assert_eq!(percent(-0.0321), "-3.2%");
        assert_eq!(plural(1, "commit"), "1 commit");
        assert_eq!(plural(2, "commit"), "2 commits");
    }

    #[test]
    fn multipliers_and_dates() {
        assert_eq!(times(0.377, 0.073), "5.2x");
        assert_eq!(times(0.112, 0.100), "1.12x");
        assert_eq!(times(0.1197, 0.100), "1.2x");
        assert_eq!(times(12.34, 1.0), "12x");
        assert_eq!(times(1.0, 0.0), "1.00x");
        assert_eq!(day("2026-01-08", false), "Jan 8");
        assert_eq!(day("2024-12-31", true), "Dec 31, 2024");
        assert_eq!(day("unknown", false), "unknown");
    }

    #[test]
    fn wraps_between_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("one incomprehensible", 5), ["one", "incomprehensible"]);
        assert_eq!(wrap("", 5), [""]);
    }

    #[test]
    fn truncates_by_columns() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("a longer subject", 11), "a longer...");
        assert_eq!(truncate("日本語テスト", 7), "日本...");
        assert_eq!(truncate("abcdef", 2), "..");
    }

    #[test]
    fn removes_escape_sequences() {
        assert_eq!(clean("a\x1b[31mb\tc"), "a [31mb c");
    }
}
