use crate::models::{LyricLine, Lyrics};
use regex::Regex;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

pub const PREVIEW_LINES: usize = 4;
pub const MAX_SHIFT_MS: i64 = 600_000;
pub(crate) const MAX_MANUAL_CHARACTERS: usize = 200_000;
const MAX_EXPANDED_LENGTH: usize = 1_000_000;
const MAX_LYRIC_LINES: usize = 5_000;
pub(crate) const MAX_LYRIC_MS: i64 = 24 * 60 * 60 * 1_000;
// Unlike the manual LRC limit, this also applies to provider and backup timestamps.
pub(crate) const MAX_SAFE_LYRIC_MS: i64 = (1_i64 << 53) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftError {
    Empty,
    Early,
    Overflow,
}

/// Zero-allocation scanner equivalent to `^\s*\[(\d+):(\d+(?:[.:]\d+)?)\]`.
fn parse_time_tag(input: &str) -> Option<(i64, &str)> {
    scan_time_tag(input).map(|(ms, rest)| (ms.min(MAX_LYRIC_MS), rest))
}

fn scan_time_tag(input: &str) -> Option<(i64, &str)> {
    let trimmed = input.trim_start();
    let rest = trimmed.strip_prefix('[')?;
    let bytes = rest.as_bytes();

    // Parse minutes: 1+ ASCII digits.
    let mut i = 0usize;
    let mut mins: u64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        mins = mins
            .saturating_mul(10)
            .saturating_add(u64::from(bytes[i] - b'0'));
        i += 1;
    }
    if i == 0 || i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    i += 1;

    // Parse whole seconds: 1+ ASCII digits.
    let sec_start = i;
    let mut secs: u64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        secs = secs
            .saturating_mul(10)
            .saturating_add(u64::from(bytes[i] - b'0'));
        i += 1;
    }
    if i == sec_start || i >= bytes.len() {
        return None;
    }

    // Parse optional fractional seconds (`.` or `:` followed by 1+ ASCII digits), rounded to ms.
    let mut frac_ms: u64 = 0;
    if bytes[i] == b'.' || bytes[i] == b':' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            let pos = i - frac_start;
            let d = u64::from(bytes[i] - b'0');
            match pos {
                0 => frac_ms += d * 100,
                1 => frac_ms += d * 10,
                2 => frac_ms += d,
                3 if d >= 5 => frac_ms += 1,
                _ => {}
            }
            i += 1;
        }
        if i == frac_start || i >= bytes.len() {
            return None;
        }
    }

    if bytes[i] != b']' {
        return None;
    }

    let total_ms = mins
        .saturating_mul(60_000)
        .saturating_add(secs.saturating_mul(1_000))
        .saturating_add(frac_ms);
    Some((i64::try_from(total_ms).unwrap_or(i64::MAX), &rest[i + 1..]))
}

/// Unknown tags such as [Chorus: All] are part of the lyrics.
fn is_lrc_header(line: &str) -> bool {
    let Some(inner) = line
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return false;
    };
    let Some((tag, _)) = inner.split_once(':') else {
        return false;
    };
    ["ti", "ar", "al", "au", "by", "offset", "re", "ve", "length", "la"]
        .iter()
        .any(|known| tag.eq_ignore_ascii_case(known))
}

const TOO_LONG: &str = "가사가 너무 깁니다. 일반 가사는 5,000줄, LRC는 번역과 간주를 포함해 시각 표기 5,000개까지 가능합니다.";
const TXT_HEADER: &str = "[MeloDesk TXT v1]";

#[cfg(test)]
fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    try_parse_lrc(lrc, false).unwrap_or_default()
}

fn try_parse_lrc(lrc: &str, strict: bool) -> Result<Vec<LyricLine>, &'static str> {
    let mut entries: Vec<(i64, String)> = Vec::new();
    let mut times: Vec<i64> = Vec::with_capacity(4);
    let mut expanded: usize = 0;

    for raw in lrc.split('\n').map(|s| s.trim_end_matches('\r')) {
        times.clear();
        let mut rest = raw;
        while let Some((ms, next)) = scan_time_tag(rest) {
            if entries.len().saturating_add(times.len()) >= MAX_LYRIC_LINES {
                return Err(TOO_LONG);
            }
            if strict && ms > MAX_LYRIC_MS {
                return Err("가사 시각은 24시간을 넘을 수 없습니다.");
            }
            times.push(ms.min(MAX_LYRIC_MS));
            rest = next;
        }
        if times.is_empty() {
            continue;
        }
        let trimmed = rest.trim();
        let trimmed = trimmed.strip_prefix('\u{200b}')
            .filter(|rest| rest.starts_with('\u{200b}') || parse_time_tag(rest).is_some())
            .unwrap_or(trimmed);
        let entry_cost = trimmed.chars().count().max(1);
        expanded = expanded.saturating_add(times.len().saturating_mul(entry_cost));
        if expanded > MAX_EXPANDED_LENGTH {
            return Err(TOO_LONG);
        }
        if times.len() == 1 {
            entries.push((times[0], trimmed.to_string()));
        } else {
            let text = trimmed.to_string();
            let last_idx = times.len() - 1;
            for &ms in &times[..last_idx] {
                entries.push((ms, text.clone()));
            }
            entries.push((times[last_idx], text));
        }
    }

    // Stable sort keeps source line order for identical timestamps.
    entries.sort_by_key(|(ms, _)| *ms);

    let mut lines: Vec<LyricLine> = Vec::with_capacity(entries.len());
    for (ms, text) in entries {
        if text.is_empty() {
            if let Some(prev) = lines.last_mut() {
                if prev.end_ms.is_none() && ms > prev.start_ms {
                    prev.end_ms = Some(ms);
                }
            }
        } else if lines.last().is_some_and(|prev| prev.start_ms == ms) {
            if let Some(prev) = lines.last_mut() {
                match prev.translation.as_mut() {
                    Some(existing) => {
                        existing.push_str(" / ");
                        existing.push_str(&text);
                    }
                    None => prev.translation = Some(text),
                }
            }
        } else {
            lines.push(LyricLine {
                start_ms: ms,
                end_ms: None,
                text,
                translation: None,
                stanza: None,
            });
        }
    }
    Ok(lines)
}

pub fn unsynced_lines(text: &str) -> Vec<LyricLine> {
    parse_plain(text, false, false).unwrap_or_default()
}

fn parse_plain(text: &str, marked: bool, strict: bool) -> Result<Vec<LyricLine>, &'static str> {
    let mut lines: Vec<LyricLine> = Vec::new();
    let mut gap = false;
    let mut expanded: usize = 0;

    for raw in text.lines().skip(usize::from(marked)) {
        let mut rest = raw;
        if !marked {
            while let Some((_, next)) = parse_time_tag(rest) {
                rest = next;
            }
        }
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            gap = true;
        } else if marked || !is_lrc_header(trimmed) {
            let trimmed = if marked {
                if let Some(translation) = trimmed.strip_prefix("↳ ") {
                    let line = lines.last_mut().filter(|line| !gap && line.translation.is_none())
                        .ok_or("번역은 원문 바로 아래에 한 줄만 입력해 주세요.")?;
                    line.translation = Some(translation.trim().to_owned());
                    continue;
                }
                trimmed.strip_prefix('\\').unwrap_or(trimmed)
            } else {
                trimmed
            };
            let line_chars = trimmed.chars().count().max(1);
            let next_expanded = expanded.saturating_add(line_chars);
            if lines.len() >= MAX_LYRIC_LINES || next_expanded > MAX_EXPANDED_LENGTH {
                if strict {
                    return Err(TOO_LONG);
                }
                break;
            }
            expanded = next_expanded;
            lines.push(LyricLine {
                start_ms: 0,
                end_ms: None,
                text: trimmed.to_string(),
                translation: None,
                stanza: if gap && !lines.is_empty() {
                    Some(true)
                } else {
                    None
                },
            });
            gap = false;
        }
    }
    Ok(lines)
}

pub fn parse_manual_lyrics(text: &str) -> Result<Lyrics, &'static str> {
    if text.len() > MAX_MANUAL_CHARACTERS && text.chars().nth(MAX_MANUAL_CHARACTERS).is_some() {
        return Err("가사는 20만 자까지 입력할 수 있습니다.");
    }
    if text.contains('\0') {
        return Err("올바른 가사 파일이 아닙니다.");
    }
    let marked = text.lines().next() == Some(TXT_HEADER);
    let timed = if marked { Vec::new() } else { try_parse_lrc(text, true)? };
    let synced = !timed.is_empty();
    let lines = if synced { timed } else { parse_plain(text, marked, true)? };
    if lines.is_empty() {
        return Err("가사를 찾을 수 없습니다.");
    }
    Ok(Lyrics { synced, lines })
}

pub fn read_lyrics_text(lrc: &str, plain: &str) -> Lyrics {
    let Ok(timed) = try_parse_lrc(lrc, false) else {
        return Lyrics { synced: false, lines: Vec::new() };
    };
    if !timed.is_empty() {
        Lyrics {
            synced: true,
            lines: timed,
        }
    } else {
        Lyrics {
            synced: false,
            lines: unsynced_lines(plain),
        }
    }
}

/// Decodes common HTML entities returned inside QQ Music / third-party LRC payloads.
/// Borrows the input without allocating when no `&` entity marker is present.
pub fn decode_html_entities_cow(input: &str) -> Cow<'_, str> {
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let replaced = if let Some(after) = rest.strip_prefix("&apos;") {
            out.push('\'');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&#39;") {
            out.push('\'');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&#x27;") {
            out.push('\'');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&quot;") {
            out.push('"');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&#34;") {
            out.push('"');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&amp;") {
            out.push('&');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&lt;") {
            out.push('<');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&gt;") {
            out.push('>');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&nbsp;") {
            out.push(' ');
            Some(after)
        } else if let Some(after) = rest.strip_prefix("&#10;") {
            out.push('\n');
            Some(after)
        } else {
            rest.strip_prefix("&#13;")
        };
        if let Some(after) = replaced {
            rest = after;
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Decodes common HTML entities returned inside QQ Music / third-party LRC payloads.
pub fn decode_html_entities(input: &str) -> String {
    decode_html_entities_cow(input).into_owned()
}

fn is_credit_line(text: &str) -> bool {
    let trimmed = text.trim_start();
    // Fast path: >95% of lyric lines contain no ':' or '：'.
    let Some(colon_idx) = trimmed.find([':', '：']) else {
        return false;
    };
    let label = trimmed[..colon_idx].trim_end();
    if label.is_empty() {
        return false;
    }
    if label.eq_ignore_ascii_case("op") || label.eq_ignore_ascii_case("sp") {
        return true;
    }
    if label.len() >= 2 && label.as_bytes()[label.len() - 2..].eq_ignore_ascii_case(b"by") {
        let role = label[..label.len() - 2].trim_end();
        if role.eq_ignore_ascii_case("lyrics")
            || role.eq_ignore_ascii_case("composed")
            || role.eq_ignore_ascii_case("arranged")
            || role.eq_ignore_ascii_case("produced")
            || role.eq_ignore_ascii_case("written")
            || role.eq_ignore_ascii_case("music")
            || role.eq_ignore_ascii_case("mixed")
            || role.eq_ignore_ascii_case("mastered")
        {
            return true;
        }
    }
    matches!(
        label,
        "作词"
            | "作曲"
            | "编曲"
            | "制作人"
            | "词"
            | "曲"
            | "编"
            | "混音"
            | "母带"
            | "录音"
            | "监制"
            | "出品"
            | "和声"
            | "吉他"
            | "贝斯"
            | "鼓"
            | "弦乐"
            | "统筹"
            | "企划"
            | "发行"
            | "人声编辑"
            | "录音室"
            | "混音室"
            | "母带处理"
    )
}

fn is_instrumental_placeholder(text: &str) -> bool {
    let t = text.trim();
    t.contains("纯音乐，请欣赏")
        || t.contains("此歌曲为没有填词的纯音乐")
        || t.contains("没有填词的纯音乐")
}

fn starts_with_ascii_ignore_case(haystack: &str, prefix: &str) -> bool {
    haystack.len() >= prefix.len()
        && haystack.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Removes non-lyric credit headers (`作词 : ...`, `词：...`, `Lyrics by：...`, `[00:00]Title - Artist`)
/// and instrumental placeholders commonly prepended by NetEase Cloud Music and QQ Music.
pub fn clean_provider_lyrics(mut lyrics: Lyrics, track_title: &str) -> Lyrics {
    let title_trimmed = track_title.trim();
    let synced = lyrics.synced;
    let mut seen_real = false;
    lyrics.lines.retain(|line| {
        let trimmed = line.text.trim();
        if trimmed.is_empty() || is_instrumental_placeholder(trimmed) || is_credit_line(trimmed) {
            return false;
        }
        // Strip leading `[00:00.xx]Track Name - Artist` announcement inserted by QQ Music.
        if !seen_real
            && synced
            && line.start_ms <= 3_000
            && !title_trimmed.is_empty()
            && trimmed.contains(" - ")
            && starts_with_ascii_ignore_case(trimmed, title_trimmed)
        {
            return false;
        }
        seen_real = true;
        true
    });
    lyrics
}

/// Extracts an LRC header tag such as `[al:Album Name]` if non-empty.
pub fn extract_lrc_header(lrc: &str, tag: &str) -> Option<String> {
    for raw in lrc.lines().take(12) {
        let trimmed = raw.trim();
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some((k, v)) = inner.split_once(':') {
                if k.eq_ignore_ascii_case(tag) {
                    let val = v.trim();
                    if !val.is_empty() {
                        return Some(val.to_string());
                    }
                }
            }
        }
    }
    None
}

#[inline]
fn is_fast_keep_cjk_char(c: char) -> bool {
    matches!(
        c,
        '\u{AC00}'..='\u{D7A3}' // Hangul Syllables (가..힣)
            | '\u{4E00}'..='\u{9FFF}' // CJK Unified Ideographs
            | '\u{3041}'..='\u{3096}' // Hiragana
            | '\u{30A1}'..='\u{30FA}' // Katakana
            | '\u{30FC}' // Katakana-Hiragana Prolonged Sound Mark (ー)
    )
}

#[inline]
fn is_fast_strip_non_ascii(c: char) -> bool {
    matches!(
        c,
        '\u{00A0}' // NBSP
            | '\u{00B7}' // middle dot ·
            | '\u{2010}'..='\u{2016}' // dashes & double vertical line
            | '\u{2018}'..='\u{2027}' // curly quotes, daggers, bullet, ellipsis
            | '\u{2669}'..='\u{266F}' // music notes ♪♫
            | '\u{3000}'..='\u{3002}' // ideographic space, 、, 。
            | '\u{3008}'..='\u{3011}' // CJK brackets 〈〉《》「」『』【】
            | '\u{3014}'..='\u{301F}' // CJK brackets & wave dash
            | '\u{30FB}' // katakana middle dot ・
            | '\u{FF01}'..='\u{FF0F}' // fullwidth ! .. /
            | '\u{FF1A}'..='\u{FF20}' // fullwidth : .. @
            | '\u{FF3B}'..='\u{FF40}' // fullwidth [ .. `
            | '\u{FF5B}'..='\u{FF65}' // fullwidth { .. ･
    )
}

fn match_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fast_ok = true;
    for c in text.chars() {
        if c.is_ascii() {
            // For ASCII (0x00..=0x7F), `[\s\p{P}\p{S}]` is exactly `is_whitespace() || is_ascii_punctuation()`.
            if !c.is_whitespace() && !c.is_ascii_punctuation() {
                out.push(c.to_ascii_lowercase());
            }
        } else if is_fast_keep_cjk_char(c) {
            out.push(c);
        } else if is_fast_strip_non_ascii(c) {
            // Stripped punctuation/symbol/whitespace.
        } else {
            fast_ok = false;
            break;
        }
    }
    if fast_ok {
        return if out.is_empty() {
            text.trim().to_string()
        } else {
            out
        };
    }

    static STRIP_RE: OnceLock<Regex> = OnceLock::new();
    let re = STRIP_RE.get_or_init(|| Regex::new(r"[\s\p{P}\p{S}]+").unwrap());
    let mut nfkc = String::with_capacity(text.len());
    nfkc.extend(text.nfkc());
    let normalized = nfkc.to_lowercase();
    let stripped = re.replace_all(&normalized, "");
    if stripped.is_empty() {
        text.trim().to_string()
    } else {
        stripped.into_owned()
    }
}

pub fn carry_translations(
    from: &[LyricLine],
    mut to: Vec<LyricLine>,
) -> Result<(Vec<LyricLine>, usize), &'static str> {
    let from_has = from.iter().any(|l| l.translation.as_deref().is_some_and(|t| !t.is_empty()));
    let to_has = to.iter().any(|l| l.translation.as_deref().is_some_and(|t| !t.is_empty()));
    if !from_has || to_has {
        return Ok((to, 0));
    }

    let mut known: HashMap<String, (usize, Vec<Option<&str>>)> =
        HashMap::with_capacity(from.len());
    for line in from {
        let key = match_key(&line.text);
        known
            .entry(key)
            .or_insert_with(|| (0, Vec::new()))
            .1
            .push(line.translation.as_deref());
    }

    // A single long translation can match thousands of repeated choruses.
    // Charge each copy before allocating it, not after serialization.
    let mut remaining = MAX_EXPANDED_LENGTH;
    let mut carried = 0;
    for line in &mut to {
        let Some((seen, found)) = known.get_mut(&match_key(&line.text)) else {
            continue;
        };
        let translation = found.get(*seen).copied().unwrap_or_else(|| {
            found.iter().rev().find_map(|t| t.filter(|s| !s.is_empty()))
        });
        *seen += 1;
        if let Some(t) = translation.filter(|s| !s.is_empty()) {
            remaining = remaining.checked_sub(t.chars().count())
                .ok_or("기존 번역을 옮기면 번역이 100만 자를 넘습니다. 가사를 확인해 주세요.")?;
            carried += 1;
            line.translation = Some(t.to_owned());
        }
    }
    Ok((to, carried))
}

pub fn try_shift_lyrics_in_place(lines: &mut [LyricLine], delta_ms: i64) -> Result<(), ShiftError> {
    if lines.is_empty() {
        return Err(ShiftError::Empty);
    }
    let overflow_err = if delta_ms < 0 {
        ShiftError::Early
    } else {
        ShiftError::Overflow
    };
    // Validate the entire shift before mutating. Both timestamps must still
    // round-trip through the WebView and the backup reader without precision loss.
    for line in lines.iter() {
        for ms in std::iter::once(line.start_ms).chain(line.end_ms) {
            let next = ms.checked_add(delta_ms).ok_or(overflow_err)?;
            if next < 0 {
                return Err(ShiftError::Early);
            }
            if next > MAX_SAFE_LYRIC_MS {
                return Err(ShiftError::Overflow);
            }
        }
    }
    if delta_ms == 0 {
        return Ok(());
    }
    for line in lines.iter_mut() {
        line.start_ms += delta_ms;
        if let Some(ref mut end) = line.end_ms {
            *end += delta_ms;
        }
    }
    Ok(())
}

pub fn shift_lyrics_in_place(lines: &mut [LyricLine], delta_ms: i64) -> bool {
    try_shift_lyrics_in_place(lines, delta_ms).is_ok()
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) const MAX_LYRIC_LINES: usize = super::MAX_LYRIC_LINES;

    pub(crate) fn parse_time_tag(input: &str) -> Option<(i64, &str)> {
        super::parse_time_tag(input)
    }
    pub(crate) fn is_lrc_header(line: &str) -> bool {
        super::is_lrc_header(line)
    }
    pub(crate) fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
        super::parse_lrc(lrc)
    }
    pub(crate) fn is_credit_line(text: &str) -> bool {
        super::is_credit_line(text)
    }
    pub(crate) fn match_key(text: &str) -> String {
        super::match_key(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synced_lrc_with_translations_and_interludes() {
        let input = "[ar:Artist]\n[00:10.00]Hello world\n[00:10.00]안녕 세상\n[00:15.50]\n[00:20.00][00:30.00]Chorus\n";
        let lines = parse_lrc(input);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].start_ms, 10_000);
        assert_eq!(lines[0].end_ms, Some(15_500));
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].translation.as_deref(), Some("안녕 세상"));
        assert_eq!(lines[1].start_ms, 20_000);
        assert_eq!(lines[1].text, "Chorus");
        assert_eq!(lines[2].start_ms, 30_000);
        assert_eq!(lines[2].text, "Chorus");
    }

    #[test]
    fn parses_unsynced_with_stanzas() {
        let input = "\n[ti:Title]\n[Chorus: All]\nLine 2\n\nLine 3\n";
        let lines = unsynced_lines(input);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "[Chorus: All]");
        assert_eq!(lines[0].stanza, None);
        assert_eq!(lines[1].stanza, None);
        assert_eq!(lines[2].stanza, Some(true));
    }

    #[test]
    fn carries_translations_nfkc_and_repeated() {
        let from = vec![
            LyricLine { start_ms: 1000, end_ms: None, text: "Hello, World!".into(), translation: Some("안녕".into()), stanza: None },
            LyricLine { start_ms: 2000, end_ms: None, text: "Hello World".into(), translation: None, stanza: None },
        ];
        let to = vec![
            LyricLine { start_ms: 1500, end_ms: None, text: "Ｈｅｌｌｏ world".into(), translation: None, stanza: None },
            LyricLine { start_ms: 2500, end_ms: None, text: "hello world".into(), translation: None, stanza: None },
            LyricLine { start_ms: 3500, end_ms: None, text: "HELLO WORLD".into(), translation: None, stanza: None },
        ];
        let (out, carried) = carry_translations(&from, to).unwrap();
        assert_eq!(carried, 2);
        assert_eq!(out[0].translation.as_deref(), Some("안녕"));
        assert_eq!(out[1].translation, None);
        assert_eq!(out[2].translation.as_deref(), Some("안녕"));
    }

    #[test]
    fn shift_rejects_negative_start() {
        let mut lines = vec![LyricLine { start_ms: 500, end_ms: Some(1500), text: "A".into(), translation: None, stanza: None }];
        assert!(!shift_lyrics_in_place(&mut lines, -600));
        assert_eq!(lines[0].start_ms, 500);
        assert!(shift_lyrics_in_place(&mut lines, -500));
        assert_eq!(lines[0].start_ms, 0);
        assert_eq!(lines[0].end_ms, Some(1000));
    }

    #[test]
    fn shifts_allow_the_exact_js_limit_but_never_cross_it() {
        let mut lines = unsynced_lines("first\nlast");
        lines[1].start_ms = MAX_SAFE_LYRIC_MS - 200;
        lines[1].end_ms = Some(MAX_SAFE_LYRIC_MS - 100);
        let original = lines.clone();
        try_shift_lyrics_in_place(&mut lines, 100).unwrap();
        assert_eq!(lines[1].end_ms, Some(9_007_199_254_740_991));
        assert_eq!(try_shift_lyrics_in_place(&mut lines, 1), Err(ShiftError::Overflow));
        try_shift_lyrics_in_place(&mut lines, -100).unwrap();
        assert_eq!(lines, original);

        lines[1].end_ms = None;
        try_shift_lyrics_in_place(&mut lines, 200).unwrap();
        let at_limit = lines.clone();
        assert_eq!(try_shift_lyrics_in_place(&mut lines, 1), Err(ShiftError::Overflow));
        assert_eq!(lines, at_limit);
    }

    #[test]
    fn shift_rejects_i64_overflow_without_partial_mutation() {
        let mut lines = vec![
            LyricLine {
                start_ms: 1_000,
                end_ms: Some(2_000),
                text: "First".into(),
                translation: None,
                stanza: None,
            },
            LyricLine {
                start_ms: i64::MAX - 50,
                end_ms: None,
                text: "Max".into(),
                translation: None,
                stanza: None,
            },
        ];
        assert!(!shift_lyrics_in_place(&mut lines, 100));
        assert_eq!(lines[0].start_ms, 1_000);
        assert_eq!(lines[0].end_ms, Some(2_000));
        assert_eq!(lines[1].start_ms, i64::MAX - 50);

        let mut end_overflow = vec![LyricLine {
            start_ms: 1_000,
            end_ms: Some(i64::MAX),
            text: "EndMax".into(),
            translation: None,
            stanza: None,
        }];
        assert!(!shift_lyrics_in_place(&mut end_overflow, 1));
        assert_eq!(end_overflow[0].start_ms, 1_000);
        assert_eq!(end_overflow[0].end_ms, Some(i64::MAX));

        assert!(!shift_lyrics_in_place(&mut end_overflow, i64::MIN));
        assert_eq!(end_overflow[0].start_ms, 1_000);
    }

    #[test]
    fn timestamp_overflow_does_not_become_plain_text() {
        let input = (0..2501)
            .map(|i| format!("[00:{i}]A\n[00:{i}]가\n"))
            .collect::<String>();
        let parsed = read_lyrics_text(&input, &input);
        assert!(parsed.lines.is_empty(), "too many timestamps must not silently discard sync");
        assert!(parse_manual_lyrics(&input).is_err());
        assert!(parse_manual_lyrics("[1440:00.001]outside").is_err());
        assert_eq!(parse_manual_lyrics("[1440:00]limit").unwrap().lines[0].start_ms, MAX_LYRIC_MS);
        assert!(parse_manual_lyrics(&"A\n".repeat(5001)).is_err());
        assert_eq!(parse_manual_lyrics(&"A\n".repeat(5000)).unwrap().lines.len(), 5000);
    }

    #[test]
    fn manual_lyrics_accept_exact_tag_and_character_limits() {
        let mut input = (0..2500)
            .map(|i| format!("[00:{i}]A\n[00:{i}]가\n"))
            .collect::<String>();
        let parsed = parse_manual_lyrics(&input).unwrap();
        assert_eq!(parsed.lines.len(), 2500);
        assert_eq!(parsed.lines[2499].translation.as_deref(), Some("가"));
        input.push_str("[42:00.001]\n");
        assert_eq!(parse_manual_lyrics(&input).unwrap_err(), TOO_LONG);

        let mut text = "𐐀".repeat(MAX_MANUAL_CHARACTERS);
        assert!(parse_manual_lyrics(&text).is_ok());
        text.push('가');
        assert!(parse_manual_lyrics(&text).is_err());
    }

    #[test]
    fn high_precision_tags_do_not_merge_or_steal_the_previous_end() {
        let lyrics = parse_manual_lyrics(
            "[00:59.999]A\n[00:59.999]번역\n[01:00.00]\n[00:59.9995]B\n\
             [01:00.001]\u{200b}\u{200b}[00:02]literal\n[1439:59.9995]",
        )
        .unwrap();
        assert_eq!(lyrics.lines.len(), 3);
        assert_eq!(lyrics.lines[0].start_ms, 59_999);
        assert_eq!(lyrics.lines[0].end_ms, Some(60_000));
        assert_eq!(lyrics.lines[0].translation.as_deref(), Some("번역"));
        assert_eq!(lyrics.lines[1].start_ms, 60_000);
        assert_eq!(lyrics.lines[1].end_ms, None);
        assert_eq!(lyrics.lines[2].start_ms, 60_001);
        assert_eq!(lyrics.lines[2].text, "\u{200b}[00:02]literal");
        assert_eq!(lyrics.lines[2].end_ms, Some(MAX_LYRIC_MS));
        assert!(parse_manual_lyrics("[1440:00.0005]bad").is_err());
    }

    #[test]
    fn translated_txt_preserves_sections_and_literal_tags() {
        let lyrics = parse_manual_lyrics("[MeloDesk TXT v1]\nFirst\n↳ 첫 줄\n\n\\↳ Second\n[00:01]Literal\n↳ 셋째\n").unwrap();
        assert!(!lyrics.synced);
        assert_eq!(lyrics.lines.len(), 3);
        assert_eq!(lyrics.lines[0].translation.as_deref(), Some("첫 줄"));
        assert_eq!(lyrics.lines[1].text, "↳ Second");
        assert_eq!(lyrics.lines[1].stanza, Some(true));
        assert_eq!(lyrics.lines[2].text, "[00:01]Literal");
        assert_eq!(lyrics.lines[2].translation.as_deref(), Some("셋째"));
        assert!(parse_manual_lyrics("[MeloDesk TXT v1]\n↳ orphan").is_err());
        assert_eq!(parse_manual_lyrics("↳ ordinary").unwrap().lines[0].text, "↳ ordinary");
    }

    #[test]
    fn parse_lrc_and_unsynced_lines_enforce_line_and_timestamp_caps() {
        // Huge timestamp is clamped to MAX_LYRIC_MS so shifting never overflows.
        let mut huge_ts = parse_lrc("[999999999999:00.00]Future\n");
        assert_eq!(huge_ts.len(), 1);
        assert_eq!(huge_ts[0].start_ms, MAX_LYRIC_MS);
        assert!(shift_lyrics_in_place(&mut huge_ts, MAX_SHIFT_MS));

        // Empty timestamp flood is capped (previously counted 0 chars per line).
        let empty_ts_bomb = "[00:01.00]\n".repeat(MAX_LYRIC_LINES + 50);
        assert!(parse_lrc(&empty_ts_bomb).is_empty());

        // Single-line repeated timestamp flood is also capped.
        let inline_ts_bomb = format!("{}Hi", "[00:01.00]".repeat(MAX_LYRIC_LINES + 50));
        assert!(parse_lrc(&inline_ts_bomb).is_empty());

        // Unsynced plain text is capped at MAX_LYRIC_LINES.
        let plain_bomb = "Line\n".repeat(MAX_LYRIC_LINES + 100);
        assert_eq!(unsynced_lines(&plain_bomb).len(), MAX_LYRIC_LINES);
    }

    #[test]
    fn match_key_ascii_fast_path_matches_unicode_regex_for_all_ascii_bytes() {
        let re = Regex::new(r"[\s\p{P}\p{S}]+").unwrap();
        for b in 0u8..=127u8 {
            let s = (b as char).to_string();
            let input = format!("A{s}B");
            let normalized = input.nfkc().collect::<String>().to_lowercase();
            let stripped = re.replace_all(&normalized, "");
            let expected = if stripped.is_empty() {
                input.trim().to_string()
            } else {
                stripped.into_owned()
            };
            assert_eq!(
                match_key(&input),
                expected,
                "mismatch for ASCII byte 0x{b:02X}"
            );
        }
        assert_eq!(match_key("  !!!  "), "!!!");
        assert_eq!(match_key("안녕, 세상!"), "안녕세상");
    }

    #[test]
    fn match_key_cjk_fast_path_matches_unicode_regex_exhaustively() {
        let re = Regex::new(r"[\s\p{P}\p{S}]+").unwrap();
        let ref_match_key = |input: &str| {
            let normalized = input.nfkc().collect::<String>().to_lowercase();
            let stripped = re.replace_all(&normalized, "");
            if stripped.is_empty() {
                input.trim().to_string()
            } else {
                stripped.into_owned()
            }
        };

        let check_range = |start: u32, end: u32| {
            for cp in start..=end {
                let Some(c) = char::from_u32(cp) else { continue };
                let input = format!("가{c}A");
                assert_eq!(
                    match_key(&input),
                    ref_match_key(&input),
                    "fast-path mismatch at U+{cp:04X} ({c:?})"
                );
            }
        };

        // Exhaustively verify all fast-path keep & strip ranges.
        check_range(0xAC00, 0xD7A3);
        check_range(0x4E00, 0x9FFF);
        check_range(0x3041, 0x3096);
        check_range(0x30A1, 0x30FA);
        check_range(0x30FC, 0x30FC);
        check_range(0x2010, 0x2027);
        check_range(0x2669, 0x266F);
        check_range(0x3000, 0x301F);
        check_range(0xFF01, 0xFF65);

        for sample in [
            "사랑해 (Love) · 밤편지!",
            "君の名は。〜夢灯籠〜",
            "Ｈｅｌｌｏ　Ｗｏｒｌｄ！",
            "a\u{0301} café",
            "  「♪」  ",
        ] {
            assert_eq!(match_key(sample), ref_match_key(sample), "sample {sample:?}");
        }
    }

    #[test]
    fn try_shift_lyrics_distinguishes_early_from_overflow() {
        let mut lines = vec![LyricLine {
            start_ms: i64::MAX - 100,
            end_ms: None,
            text: "Huge".into(),
            translation: None,
            stanza: None,
        }];
        assert_eq!(
            try_shift_lyrics_in_place(&mut lines, 500),
            Err(ShiftError::Overflow)
        );
        assert_eq!(lines[0].start_ms, i64::MAX - 100);

        let mut early = vec![LyricLine {
            start_ms: 100,
            end_ms: None,
            text: "Start".into(),
            translation: None,
            stanza: None,
        }];
        assert_eq!(
            try_shift_lyrics_in_place(&mut early, -200),
            Err(ShiftError::Early)
        );
    }

    #[test]
    fn decodes_html_entities_and_cleans_provider_credits() {
        let raw = "[ti:Love wins all]\n[al:The Winning]\n[00:00.59]Love wins all - IU (아이유)\n[00:03.71]词：아이유\n[00:04.56]曲：서동환\n[00:23.64]Dearest Darling &amp; My &apos;universe&apos;\n[00:28.11]날 데려가 줄래\n";
        let decoded = decode_html_entities(raw);
        assert_eq!(
            extract_lrc_header(&decoded, "al").as_deref(),
            Some("The Winning")
        );
        let parsed = read_lyrics_text(&decoded, &decoded);
        let cleaned = clean_provider_lyrics(parsed, "Love wins all");
        assert!(cleaned.synced);
        assert_eq!(cleaned.lines.len(), 2);
        assert_eq!(cleaned.lines[0].text, "Dearest Darling & My 'universe'");
        assert_eq!(cleaned.lines[1].text, "날 데려가 줄래");

        let instrumental = read_lyrics_text("[00:00.00]纯音乐，请欣赏", "");
        assert!(clean_provider_lyrics(instrumental, "Intro").lines.is_empty());
    }

    #[test]
    fn zero_regex_lrc_and_credit_scanners_match_reference_regex_spec() {
        let time_re = Regex::new(r"^\s*\[(\d+):(\d+(?:[.:]\d+)?)\]").unwrap();
        let time_cases = [
            "[00:10.00]Hello",
            "  [01:23.4]Hi",
            "[02:05:50]ColonFrac",
            "[00:15.9999]RoundUp",
            "[00:00.4565]HalfUp",
            "[120:03]NoFrac",
            "[ar:Artist]",
            "[00:10.]BadFrac",
            "[00:]NoSec",
            "[:10]NoMin",
            "plain text",
        ];
        for case in time_cases {
            let expected = time_re.captures(case).map(|cap| {
                let mins: f64 = cap[1].parse().unwrap_or(0.0);
                let sec_raw = &cap[2];
                let secs: f64 = if sec_raw.contains(':') {
                    sec_raw.replace(':', ".").parse().unwrap_or(0.0)
                } else {
                    sec_raw.parse().unwrap_or(0.0)
                };
                let ms = (mins * 60_000.0 + secs * 1000.0).round() as i64;
                (ms, &case[cap[0].len()..])
            });
            assert_eq!(parse_time_tag(case), expected, "mismatch for {case:?}");
        }

        let header_re = Regex::new(r"(?i)^\[(ti|ar|al|au|by|offset|re|ve|length|la):.*\]$").unwrap();
        for case in [
            "[ar:Artist]",
            "[Chorus: All]",
            "[TI:Title]",
            "[al:]",
            "[:empty]",
            "[00:10.00]",
            "[ar:Artist] trailing",
            "Hello",
        ] {
            assert_eq!(is_lrc_header(case), header_re.is_match(case), "header mismatch for {case:?}");
        }

        let credit_re = Regex::new(
            r"(?i)^\s*(?:作词|作曲|编曲|制作人|词|曲|编|混音|母带|录音|监制|出品|和声|吉他|贝斯|鼓|弦乐|统筹|企划|发行|人声编辑|录音室|混音室|母带处理|OP|SP|Lyrics\s*by|Composed\s*by|Arranged\s*by|Produced\s*by|Written\s*by|Music\s*by|Mixed\s*by|Mastered\s*by)\s*[:：]",
        )
        .unwrap();
        for case in [
            "作词 : 아이유",
            "  词：홍길동",
            "母带处理：Studio",
            "OP: Sony Music",
            "sp : Label",
            "Lyrics by: Jane",
            "COMPOSED   BY：John",
            "Masteredby: Bob",
            "Hello: world",
            "Just a normal lyric line",
            "by: someone",
            ": empty",
        ] {
            assert_eq!(is_credit_line(case), credit_re.is_match(case), "credit mismatch for {case:?}");
        }

        assert!(matches!(decode_html_entities_cow("plain text"), Cow::Borrowed("plain text")));
        assert_eq!(decode_html_entities_cow("a &amp; b"), "a & b");
    }
}
