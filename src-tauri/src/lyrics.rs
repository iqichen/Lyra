use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::models::{LyricLine, LyricWord, LyricsPayload};
use crate::qrc_crypto::{inflate_zlib, try_decrypt_qrc};
use crate::settings::data_dir;

const MAX_LYRIC_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINES: usize = 4000;
const MAX_LINE_BYTES: usize = 4096;
const MAX_STAMPS_PER_LINE: usize = 24;
const MAX_WORDS_PER_LINE: usize = 512;

#[derive(Debug, Clone)]
pub struct ParsedLyric {
    pub lines: Vec<LyricLine>,
    pub is_word_synced: bool,
}

fn unescape_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            // Bound search to 12 bytes to keep entity scanning strictly O(N)
            let max_end = (i + 12).min(bytes.len());
            // The byte limit can fall inside a multibyte character. Only slice
            // UTF-8 at the ASCII delimiter, never at the search window's edge.
            if let Some(rel_semi) = bytes[i..max_end].iter().position(|&b| b == b';') {
                let entity = &input[i + 1..i + rel_semi];
                let replaced = match entity {
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "amp" => Some('&'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if entity.starts_with('#') => {
                        entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(ch) = replaced {
                    out.push(ch);
                    i += rel_semi + 1;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_lyric_content(raw: &str) -> String {
    if let Some(pos) = raw.find("LyricContent") {
        let rest = &raw[pos + "LyricContent".len()..];
        if let Some(eq) = rest.find('=') {
            let after_eq = rest[eq + 1..].trim_start();
            if let Some(quote) = after_eq.chars().next() {
                if quote == '"' || quote == '\'' {
                    let body = &after_eq[1..];
                    // Anchor to the closing `/>` of THIS <Lyric_1 .../> node (or </LyricInfo>)
                    // rather than crossing into a hypothetical <Lyric_2>, while still staying
                    // 100% immune to unescaped quotes inside lyric/credit lines!
                    let closing_tag = format!("{quote}/>");
                    let bound = body
                        .find(&closing_tag)
                        .map(|i| i + 1)
                        .or_else(|| body.find("/>"))
                        .or_else(|| body.find("</LyricInfo>"))
                        .unwrap_or(body.len());
                    if let Some(end) = body[..bound].rfind(quote) {
                        return unescape_xml_entities(&body[..end]);
                    }
                    if let Some(end) = body.rfind(quote) {
                        return unescape_xml_entities(&body[..end]);
                    }
                }
            }
        }
    }
    raw.to_string()
}

fn parse_offset_tag(content: &str) -> i64 {
    for raw_row in content.split(['\n', '\r']).take(32) {
        let row = raw_row.trim();
        if let Some(rest) = row.strip_prefix("[offset:").or_else(|| row.strip_prefix("[OFFSET:")) {
            if let Some(close) = rest.find(']') {
                if let Ok(v) = rest[..close].trim().parse::<i64>() {
                    return v.clamp(-60_000, 60_000);
                }
            }
        }
    }
    0
}

fn parse_qrc_words(body: &str, line_start: i64, line_dur: i64) -> Vec<LyricWord> {
    let mut words = Vec::new();
    let mut cursor = 0usize;
    let mut text_start = 0usize;

    while cursor < body.len() && words.len() < MAX_WORDS_PER_LINE {
        let Some(rel_open) = body[cursor..].find('(') else {
            break;
        };
        let open = cursor + rel_open;
        let max_close = (open + 32).min(body.len());
        let Some(rel_close) = body.as_bytes()[open + 1..max_close]
            .iter().position(|&b| b == b')') else {
            cursor = open + 1;
            continue;
        };
        let inside = &body[open + 1..open + 1 + rel_close];
        let mut parts = inside.split(',');
        let p0 = parts.next().and_then(|s| s.trim().parse::<i64>().ok());
        let p1 = parts.next().and_then(|s| s.trim().parse::<i64>().ok());
        let p2 = parts.next();
        let extra = parts.next();

        let valid_stamp = p0.is_some()
            && p1.is_some()
            && extra.is_none()
            && p2.map(|s| s.trim().parse::<i64>().is_ok()).unwrap_or(true);

        if valid_stamp {
            let start = p0.unwrap().clamp(0, 86_400_000);
            let dur = p1.unwrap().clamp(1, 300_000);
            let text = &body[text_start..open];
            if !text.is_empty() {
                words.push(LyricWord {
                    text: text.to_string(),
                    start_ms: start,
                    duration_ms: dur,
                });
            }
            cursor = open + 1 + rel_close + 1;
            text_start = cursor;
        } else {
            cursor = open + 1;
        }
    }

    // Preserve any trailing literal text after the last timestamp marker
    if !words.is_empty() && text_start < body.len() {
        let tail = &body[text_start..];
        if !tail.trim().is_empty() {
            let last_end = words
                .last()
                .map(|w| w.start_ms.saturating_add(w.duration_ms))
                .unwrap_or(line_start);
            let line_end = line_start.saturating_add(line_dur);
            let tail_dur = (line_end - last_end).clamp(50, 5_000);
            words.push(LyricWord {
                text: tail.to_string(),
                start_ms: last_end,
                duration_ms: tail_dur,
            });
        }
    }
    words
}

fn parse_qrc_lines(content: &str, offset_ms: i64) -> (Vec<LyricLine>, bool) {
    let mut lines = Vec::new();
    let mut any_words = false;
    for raw_row in content.split(['\n', '\r']) {
        if lines.len() >= MAX_LINES {
            break;
        }
        if raw_row.len() > MAX_LINE_BYTES {
            continue;
        }
        let row = raw_row.trim();
        if !row.starts_with('[') {
            continue;
        }
        let Some(close) = row.find(']') else {
            continue;
        };
        let header = &row[1..close];
        let Some((s_str, d_str)) = header.split_once(',') else {
            continue;
        };
        let (Ok(raw_start), Ok(raw_dur)) =
            (s_str.trim().parse::<i64>(), d_str.trim().parse::<i64>())
        else {
            continue;
        };
        if !(0..=86_400_000).contains(&raw_start) {
            continue;
        }
        let start_ms = raw_start.saturating_add(offset_ms).max(0);
        let duration_ms = raw_dur.clamp(1, 600_000);
        let body = &row[close + 1..];
        let mut words = parse_qrc_words(body, raw_start, duration_ms);
        if offset_ms != 0 {
            for w in &mut words {
                w.start_ms = w.start_ms.saturating_add(offset_ms).max(0);
            }
        }
        if !words.is_empty() {
            any_words = true;
        }
        let text = if words.is_empty() {
            body.trim().to_string()
        } else {
            words.iter().map(|w| w.text.as_str()).collect::<String>()
        };
        if !text.is_empty() {
            lines.push(LyricLine {
                start_ms,
                duration_ms,
                text,
                translation: None,
                words,
            });
        }
    }
    (lines, any_words)
}

fn parse_lrc_timestamp(tag: &str) -> Option<i64> {
    let (min_s, sec_part) = tag.split_once(':')?;
    let mins: i64 = min_s.trim().parse().ok()?;
    if !(0..=600).contains(&mins) {
        return None;
    }
    let (sec_s, frac_s) = if let Some(pair) = sec_part.split_once('.') {
        pair
    } else if let Some(pair) = sec_part.split_once(':') {
        pair
    } else {
        (sec_part, "")
    };
    let secs: i64 = sec_s.trim().parse().ok()?;
    if !(0..=59).contains(&secs) {
        return None;
    }
    let ms: i64 = if frac_s.is_empty() {
        0
    } else {
        let digits: String = frac_s
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .take(3)
            .collect();
        if digits.is_empty() {
            0
        } else {
            let mut padded = digits;
            while padded.len() < 3 {
                padded.push('0');
            }
            padded.parse().ok()?
        }
    };
    mins.checked_mul(60_000)?
        .checked_add(secs.checked_mul(1_000)?)?
        .checked_add(ms)
}

fn parse_lrc_lines(content: &str, offset_ms: i64) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw_row in content.split(['\n', '\r']) {
        if lines.len() >= MAX_LINES {
            break;
        }
        if raw_row.len() > MAX_LINE_BYTES {
            continue;
        }
        let mut rest = raw_row.trim();
        let mut stamps = Vec::new();
        while rest.starts_with('[') && stamps.len() < MAX_STAMPS_PER_LINE {
            if let Some(close) = rest.find(']') {
                let tag = &rest[1..close];
                if let Some(ms) = parse_lrc_timestamp(tag) {
                    stamps.push(ms.saturating_add(offset_ms).max(0));
                    rest = &rest[close + 1..];
                    continue;
                }
            }
            break;
        }
        let body = rest.trim();
        if body.is_empty() || stamps.is_empty() {
            continue;
        }
        for start_ms in stamps {
            if lines.len() >= MAX_LINES {
                break;
            }
            lines.push(LyricLine {
                start_ms,
                duration_ms: 0,
                text: body.to_string(),
                translation: None,
                words: Vec::new(),
            });
        }
    }

    // Merge identical-timestamp lines cleanly (e.g. bilingual dual-line LRC) instead of creating 1ms ghosts
    lines.sort_by_key(|l| l.start_ms);
    let mut merged: Vec<LyricLine> = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(prev) = merged.last_mut() {
            if prev.start_ms == line.start_ms {
                if prev.translation.is_none() && prev.text != line.text {
                    prev.translation = Some(line.text);
                }
                continue;
            }
        }
        merged.push(line);
    }
    merged
}

pub fn parse_lyrics_detailed(raw: &str) -> ParsedLyric {
    let content = extract_lyric_content(raw);
    let offset_ms = parse_offset_tag(&content);
    let (mut lines, is_word_synced) = parse_qrc_lines(&content, offset_ms);
    if lines.is_empty() {
        lines = parse_lrc_lines(&content, offset_ms);
    }
    lines.sort_by_key(|l| l.start_ms);
    for i in 0..lines.len() {
        if lines[i].duration_ms == 0 {
            lines[i].duration_ms = if i + 1 == lines.len() {
                4000
            } else {
                lines[i + 1]
                    .start_ms
                    .saturating_sub(lines[i].start_ms)
                    .clamp(1, 30_000)
            };
        }
    }
    ParsedLyric {
        lines,
        is_word_synced,
    }
}

#[cfg(test)]
pub fn parse_lyrics(raw: &str) -> Vec<LyricLine> {
    parse_lyrics_detailed(raw).lines
}

fn read_bounded_bytes(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    let mut limited = file.take((max_bytes + 1) as u64);
    limited.read_to_end(&mut buf).ok()?;
    if buf.is_empty() || buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

fn decode_text_fallback(raw: &[u8]) -> Option<String> {
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let u16s: Vec<u16> = raw[2..]
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&u16s).ok();
    }
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        let u16s: Vec<u16> = raw[2..]
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&u16s).ok();
    }
    String::from_utf8(raw.to_vec()).ok()
}

pub fn read_lyric_file(path: &Path) -> Option<ParsedLyric> {
    let raw = read_bounded_bytes(path, MAX_LYRIC_FILE_BYTES)?;
    let text = if raw.len() >= 2
        && raw[0] == 0x78
        && ((raw[0] as u16) * 256 + raw[1] as u16) % 31 == 0
        && (raw[1] & 32) == 0
    {
        inflate_zlib(&raw)?
    } else if let Some(decrypted) = try_decrypt_qrc(&raw) {
        decrypted
    } else {
        decode_text_fallback(&raw)?
    };

    let trimmed = text.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
    if !trimmed.starts_with('<') && !trimmed.starts_with('[') {
        return None;
    }
    let parsed = parse_lyrics_detailed(trimmed);
    if parsed.lines.is_empty() {
        None
    } else {
        Some(parsed)
    }
}

fn strip_parens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    for ch in s.chars() {
        match ch {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Converts fullwidth ASCII to halfwidth, folds common Latin diacritics, and normalizes
/// high-frequency Traditional/Japanese CJK variants to Simplified for loose fallback matching.
fn fold_char_loose(ch: char) -> char {
    match ch {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
        'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
        'ñ' | 'Ñ' => 'n',
        'ç' | 'Ç' => 'c',
        'ý' | 'ÿ' | 'Ý' => 'y',
        // Common Traditional / Kanji -> Simplified pairs in CJK music titles & artists
        '愛' => '爱', '師' => '师', '樂' => '乐', '夢' => '梦', '國' => '国',
        '風' => '风', '雲' => '云', '電' => '电', '車' => '车', '馬' => '马',
        '鳥' => '鸟', '魚' => '鱼', '龍' => '龙', '飛' => '飞', '門' => '门',
        '開' => '开', '關' => '关', '問' => '问', '間' => '间', '聞' => '闻',
        '聽' => '听', '見' => '见', '視' => '视', '覺' => '觉', '觀' => '观',
        '說' => '说', '話' => '话', '語' => '语', '詩' => '诗', '詞' => '词',
        '誰' => '谁', '請' => '请', '讓' => '让', '記' => '记', '許' => '许',
        '認' => '认', '識' => '识', '變' => '变', '戀' => '恋', '傷' => '伤',
        '離' => '离', '別' => '别', '難' => '难', '過' => '过', '還' => '还',
        '這' => '这', '進' => '进', '遠' => '远', '邊' => '边', '達' => '达',
        '選' => '选', '遺' => '遗', '願' => '愿', '顔' | '顏' => '颜',
        '頭' => '头', '題' => '题', '類' => '类', '點' => '点', '黨' => '党',
        '無' => '无', '為' | '爲' => '为', '與' => '与', '從' => '从',
        '來' => '来', '時' => '时', '會' => '会', '個' => '个', '們' => '们',
        '對' => '对', '將' => '将', '應' => '应', '當' => '当', '後' => '后',
        '裏' | '裡' => '里', '發' => '发', '現' => '现', '實' => '实',
        '寫' => '写', '畫' => '画', '書' => '书', '經' => '经', '紅' => '红',
        '藍' => '蓝', '綠' => '绿', '黃' => '黄', '銀' => '银', '鐘' => '钟',
        '鏡' => '镜', '長' => '长', '張' => '张', '陳' => '陈', '鄧' => '邓',
        '鄭' => '郑', '劉' => '刘', '孫' => '孙', '趙' => '赵', '楊' => '杨',
        '葉' => '叶', '蘇' => '苏', '盧' => '卢', '謝' => '谢',
        '韓' => '韩', '韋' => '韦', '蔣' => '蒋', '沈' => '沈', '莊' => '庄',
        '華' => '华', '東' => '东', '萬' => '万', '兩' => '两', '雙' => '双',
        '單' => '单', '號' => '号', '聲' => '声', '響' => '响', '歌' => '歌',
        '歲' => '岁', '殘' => '残', '斷' => '断', '橋' => '桥', '櫻' => '樱',
        '樹' => '树', '淚' => '泪', '溫' => '温', '滿' => '满',
        '漸' => '渐', '燈' => '灯', '燒' => '烧', '熱' => '热', '獨' => '独',
        '環' => '环', '異' => '异', '痛' => '痛', '盡' => '尽',
        '睜' => '睁', '睡' => '睡', '確' => '确', '禮' => '礼', '種' => '种',
        '稱' => '称', '空' => '空', '節' => '节', '簡' => '简', '純' => '纯',
        '紙' => '纸', '細' => '细', '終' => '终', '結' => '结', '絕' => '绝',
        '給' => '给', '絡' => '络', '線' => '线', '總' => '总', '續' => '续',
        '網' => '网', '羅' => '罗', '美' => '美', '義' => '义', '聯' => '联',
        '舊' => '旧', '舉' => '举',
        '裝' => '装', '親' => '亲', '觸' => '触', '計' => '计',
        '談' => '谈', '調' => '调', '證' => '证', '譯' => '译',
        '讀' => '读', '貝' => '贝', '質' => '质', '購' => '购', '賣' => '卖',
        '轉' => '转', '輕' => '轻', '載' => '载', '輩' => '辈', '輝' => '辉',
        '輪' => '轮', '輸' => '输', '辭' => '辞', '辦' => '办',
        '運' => '运', '遊' => '游', '際' => '际', '隨' => '随', '險' => '险',
        '隱' => '隐', '雖' => '虽', '雜' => '杂', '雞' => '鸡', '靈' => '灵',
        '靜' => '静', '頁' => '页', '順' => '顺', '須' => '须',
        '預' => '预', '領' => '领', '頻' => '频', '顆' => '颗', '額' => '额',
        '飲' => '饮', '餘' => '余', '館' => '馆', '驅' => '驱', '驗' => '验',
        '體' => '体', '髮' => '发', '鬧' => '闹', '鬱' => '郁', '鮮' => '鲜',
        '鳴' => '鸣', '麗' => '丽', '齊' => '齐', '齒' => '齿',
        '黒' => '黑', '広' => '广', '桜' => '樱', '沢' => '泽', '辺' => '边',
        '気' => '气', '恋' => '恋', '駅' => '站', '転' => '转', '実' => '实',
        '宝' => '宝', '対' => '对', '声' => '声', '楽' => '乐', '絵' => '绘',
        '続' => '续', '読' => '读', '訳' => '译', '変' => '变', '伝' => '传',
        _ => ch,
    }
}

fn normalize_strict(s: &str) -> String {
    s.chars()
        .map(|ch| match ch {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            _ => ch,
        })
        .flat_map(|c| c.to_lowercase())
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn normalize_loose(s: &str) -> String {
    s.chars()
        .map(fold_char_loose)
        .flat_map(|c| c.to_lowercase())
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn split_artist_tokens_loose(artist: &str) -> Vec<String> {
    let cleaned = strip_parens(artist);
    let mut out = Vec::new();
    for raw in cleaned.split(['/', '_', '、', '&', ',', '，', ';', '；', '+']) {
        let tok = normalize_loose(raw);
        if !tok.is_empty() && !out.contains(&tok) {
            out.push(tok);
        }
    }
    out
}

/// Version flag bitmask extracted from song title/parens so studio vs live/DJ/instrumental/language
/// variants never accidentally cross-match.
const VER_LIVE: u16 = 1 << 0;
const VER_INST: u16 = 1 << 1;
const VER_DJ: u16 = 1 << 2;
const VER_REMIX: u16 = 1 << 3;
const VER_ACOUSTIC: u16 = 1 << 4;
const VER_JP: u16 = 1 << 5;
const VER_CANTONESE: u16 = 1 << 6;
const VER_EN: u16 = 1 << 7;

fn extract_version_flags(title: &str) -> u16 {
    let lower = normalize_loose(title);
    let mut flags = 0u16;
    if lower.contains("live") || lower.contains("现场") || lower.contains("演唱会") {
        flags |= VER_LIVE;
    }
    if lower.contains("伴奏")
        || lower.contains("纯音乐")
        || lower.contains("instrumental")
        || lower.contains("offvocal")
    {
        flags |= VER_INST;
    }
    if lower.contains("dj版") || lower.ends_with("dj") {
        flags |= VER_DJ;
    }
    if lower.contains("remix") || lower.contains("混音") {
        flags |= VER_REMIX;
    }
    if lower.contains("acoustic") || lower.contains("木吉他") || lower.contains("不插电") {
        flags |= VER_ACOUSTIC;
    }
    if lower.contains("日文") || lower.contains("日语") || lower.contains("japanese") || lower.contains("jpver") {
        flags |= VER_JP;
    }
    if lower.contains("粤语") || lower.contains("cantonese") {
        flags |= VER_CANTONESE;
    }
    if lower.contains("英文") || lower.contains("英语") || lower.contains("englishver") {
        flags |= VER_EN;
    }
    flags
}

struct QueryKeys {
    title_strict: String,
    title_loose: String,
    title_bare_strict: String,
    title_bare_loose: String,
    title_is_short: bool,
    version_flags: u16,
    artist_loose: String,
    artist_tokens: Vec<String>,
    album_loose: String,
    dur_sec: Option<i64>,
}

impl QueryKeys {
    fn build(title: &str, artist: &str, album: &str, duration_ms: i64) -> Option<Self> {
        let title_strict = normalize_strict(title);
        let title_loose = normalize_loose(title);
        let bare = strip_parens(title);
        let title_bare_strict = normalize_strict(&bare);
        let title_bare_loose = normalize_loose(&bare);
        if title_loose.is_empty() && title_bare_loose.is_empty() {
            return None;
        }
        let check_len = if !title_bare_loose.is_empty() {
            title_bare_loose.chars().count()
        } else {
            title_loose.chars().count()
        };
        let dur_sec = if duration_ms > 1_000 {
            Some((duration_ms + 500) / 1000)
        } else {
            None
        };
        Some(Self {
            title_strict,
            title_loose,
            title_bare_strict,
            title_bare_loose,
            title_is_short: check_len <= 2,
            version_flags: extract_version_flags(title),
            artist_loose: normalize_loose(&strip_parens(artist)),
            artist_tokens: split_artist_tokens_loose(artist),
            album_loose: normalize_loose(&strip_parens(album)),
            dur_sec,
        })
    }
}

struct IndexedQrc {
    stem: String,
    path: PathBuf,
    mtime: SystemTime,
    file_dur_ms: i64,
    // Pre-computed normalized keys (zero string allocs during candidate scoring!)
    title_strict: String,
    title_loose: String,
    title_bare_strict: String,
    title_bare_loose: String,
    version_flags: u16,
    artist_full_loose: String,
    artist_bare_loose: String,
    artist_tokens: Vec<String>,
    album_loose: String,
    dur_sec: Option<i64>,
}

impl IndexedQrc {
    fn from_path(stem: String, path: PathBuf, mtime: SystemTime) -> Self {
        // QQ Music cache filename pattern: "{Artist} - {Title} - {DurationSec} - {Album}"
        let parts: Vec<&str> = stem.split(" - ").collect();
        let (file_artist, file_title, dur_sec, file_album) = if parts.len() >= 4 {
            let dur = parts[2].trim().parse::<i64>().ok().filter(|&s| (10..=3600).contains(&s));
            (parts[0], parts[1], dur, parts[3..].join(" - "))
        } else if parts.len() == 3 {
            let dur = parts[2].trim().parse::<i64>().ok().filter(|&s| (10..=3600).contains(&s));
            (parts[0], parts[1], dur, String::new())
        } else if parts.len() == 2 {
            (parts[0], parts[1], None, String::new())
        } else {
            (stem.as_str(), stem.as_str(), None, String::new())
        };

        let bare_title = strip_parens(file_title);
        let bare_artist = strip_parens(file_artist);
        let file_dur_ms = dur_sec.map(|s| s * 1000).unwrap_or(0);

        Self {
            title_strict: normalize_strict(file_title),
            title_loose: normalize_loose(file_title),
            title_bare_strict: normalize_strict(&bare_title),
            title_bare_loose: normalize_loose(&bare_title),
            version_flags: extract_version_flags(file_title),
            artist_full_loose: normalize_loose(file_artist),
            artist_bare_loose: normalize_loose(&bare_artist),
            artist_tokens: split_artist_tokens_loose(file_artist),
            album_loose: normalize_loose(&strip_parens(&file_album)),
            dur_sec,
            file_dur_ms,
            stem,
            path,
            mtime,
        }
    }

    /// Strict constraint-first scorer: eliminates short-title/whole-stem/version/album false hits!
    fn score(&self, q: &QueryKeys) -> Option<i32> {
        let mut score = 0i32;

        // 1. Title check (STRICTLY against parsed title field — never against whole filename!)
        let exact_full = (!q.title_strict.is_empty() && self.title_strict == q.title_strict)
            || (!q.title_loose.is_empty() && self.title_loose == q.title_loose);
        let exact_bare = (!q.title_bare_strict.is_empty()
            && self.title_bare_strict == q.title_bare_strict)
            || (!q.title_bare_loose.is_empty() && self.title_bare_loose == q.title_bare_loose);

        if exact_full {
            score += 120;
        } else if exact_bare {
            score += 100;
        } else if !q.title_is_short {
            let f_len = self.title_bare_loose.chars().count();
            let q_len = q.title_bare_loose.chars().count();
            if f_len >= 3
                && q_len >= 3
                && (self.title_bare_loose.contains(&q.title_bare_loose)
                    || q.title_bare_loose.contains(&self.title_bare_loose))
            {
                score += 55;
            } else {
                return None;
            }
        } else {
            // 1–2 char titles (e.g. "听", "光", "11") require exact title match!
            return None;
        }

        // 2. Hard version-conflict rejection (e.g. studio vs Live / DJ / Instrumental / JP ver)
        let ver_diff = q.version_flags ^ self.version_flags;
        if ver_diff != 0 {
            let hard_mask = VER_INST | VER_DJ | VER_REMIX | VER_JP | VER_CANTONESE | VER_EN;
            if (ver_diff & hard_mask) != 0 {
                return None;
            }
            // Soft mismatch (e.g. Live/Acoustic): heavy penalty unless album+duration prove match
            score -= 45;
        }

        // 3. Artist check (token-level matching; ignores dangerous 1-char substring hits)
        let mut artist_matched = false;
        if q.artist_loose.is_empty() {
            artist_matched = exact_full || exact_bare;
        } else if self.artist_bare_loose == q.artist_loose
            || self.artist_full_loose == q.artist_loose
        {
            score += 90;
            artist_matched = true;
        } else if !q.artist_tokens.is_empty() {
            let mut exact_hits = 0i32;
            let mut soft_hits = 0i32;
            for qtok in &q.artist_tokens {
                if self.artist_tokens.iter().any(|ft| ft == qtok) {
                    exact_hits += 1;
                } else if qtok.chars().count() >= 2
                    && (self.artist_bare_loose.contains(qtok)
                        || self.artist_full_loose.contains(qtok))
                {
                    soft_hits += 1;
                }
            }
            if exact_hits > 0 {
                score += 65 + (exact_hits * 15).min(30);
                artist_matched = true;
            } else if soft_hits > 0 {
                score += 45 + (soft_hits * 12).min(24);
                artist_matched = true;
            }
        }

        // 4. Album tie-breaker & version disambiguator (fixes same-title/same-duration songs!)
        let mut album_matched = false;
        if !q.album_loose.is_empty() && !self.album_loose.is_empty() {
            if self.album_loose == q.album_loose {
                score += 70;
                album_matched = true;
            } else if q.album_loose.chars().count() >= 3
                && self.album_loose.chars().count() >= 3
                && (self.album_loose.contains(&q.album_loose)
                    || q.album_loose.contains(&self.album_loose))
            {
                score += 35;
                album_matched = true;
            }
        }

        // 5. Duration check
        let mut dur_close = false;
        if let (Some(qd), Some(fd)) = (q.dur_sec, self.dur_sec) {
            let diff = (qd - fd).abs();
            if diff <= 2 {
                score += 50;
                dur_close = true;
            } else if diff <= 6 {
                score += 25;
                dur_close = true;
            } else if diff > 30 && !album_matched {
                // Reject blatantly different-length version (e.g. 1min clip vs 5min live)
                return None;
            } else if diff > 15 {
                score -= 25;
            }
        }

        // A matching length alone is common across covers. Never override a conflicting credit.
        if !artist_matched && !q.artist_tokens.is_empty() && !self.artist_tokens.is_empty() {
            return None;
        }
        if ver_diff != 0 && !(album_matched && dur_close) {
            return None;
        }
        let accepted = artist_matched || ((exact_full || exact_bare) && (dur_close || album_matched));
        if accepted && score >= 110 {
            Some(score)
        } else {
            None
        }
    }
}

fn safe_filename_part(s: &str) -> String {
    let invalid = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    s.trim()
        .chars()
        .map(|c| {
            if invalid.contains(&c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim_end_matches([' ', '.'])
        .to_string()
}

pub fn qq_music_lyric_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|d| {
        d.join("Tencent")
            .join("QQMusic")
            .join("QQMusicCache")
            .join("QQMusicLyricNew")
    })
}

struct ParsedCacheEntry {
    key: (PathBuf, SystemTime, u64),
    parsed: Arc<ParsedLyric>,
}

/// In-memory QQ Music lyric directory index + bounded 32-entry `Arc` LRU parsed cache.
struct LyricsIndex {
    dirty: bool,
    dir_mtime: Option<SystemTime>,
    main_files: Vec<IndexedQrc>,
    tr_files: Vec<IndexedQrc>,
    lru: VecDeque<ParsedCacheEntry>,
}

impl LyricsIndex {
    fn new() -> Self {
        Self {
            dirty: true,
            dir_mtime: None,
            main_files: Vec::new(),
            tr_files: Vec::new(),
            lru: VecDeque::with_capacity(32),
        }
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn ensure_fresh(&mut self, root: &Path, force: bool) {
        let cur_mtime = fs::metadata(root).ok().and_then(|m| m.modified().ok());
        if !force && !self.dirty && self.dir_mtime.is_some() && self.dir_mtime == cur_mtime {
            return;
        }
        let Ok(entries) = fs::read_dir(root) else {
            // Preserve previous good index on transient directory read error!
            return;
        };

        let mut next_main = Vec::new();
        let mut next_tr = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let is_main = name.ends_with("_qm.qrc");
            let is_tr = !is_main && name.ends_with("_qmts.qrc");
            if !is_main && !is_tr {
                continue;
            }
            let suffix_len = if is_main { 7 } else { 9 };
            let stem = name[..name.len() - suffix_len].to_string();
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let item = IndexedQrc::from_path(stem, path, mtime);
            if is_main {
                next_main.push(item);
            } else {
                next_tr.push(item);
            }
        }
        self.main_files = next_main;
        self.tr_files = next_tr;
        self.dir_mtime = cur_mtime;
        self.dirty = false;
    }

    fn read_cached(&mut self, path: &Path) -> Option<Arc<ParsedLyric>> {
        let meta = fs::metadata(path).ok()?;
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let len = meta.len();
        let key = (path.to_path_buf(), mtime, len);

        if let Some(pos) = self.lru.iter().position(|e| e.key == key) {
            let entry = self.lru.remove(pos).unwrap();
            let arc = Arc::clone(&entry.parsed);
            self.lru.push_back(entry);
            return Some(arc);
        }

        let parsed = Arc::new(read_lyric_file(path)?);
        if self.lru.len() >= 32 {
            self.lru.pop_front();
        }
        self.lru.push_back(ParsedCacheEntry {
            key,
            parsed: Arc::clone(&parsed),
        });
        Some(parsed)
    }

    fn find_main(
        &mut self,
        root: &Path,
        q: &QueryKeys,
        force_rescan: bool,
    ) -> Option<(Arc<ParsedLyric>, i64, String)> {
        self.ensure_fresh(root, force_rescan);

        let mut matches: Vec<(i32, SystemTime, PathBuf, i64, String)> = Vec::new();
        for item in &self.main_files {
            if let Some(score) = item.score(q) {
                matches.push((
                    score,
                    item.mtime,
                    item.path.clone(),
                    item.file_dur_ms,
                    item.stem.clone(),
                ));
            }
        }
        matches.sort_by(|x, y| y.0.cmp(&x.0).then_with(|| y.1.cmp(&x.1)));
        for (_, _, path, file_dur, stem) in matches.into_iter().take(6) {
            if let Some(parsed) = self.read_cached(&path) {
                let dur = if file_dur > 0 {
                    file_dur
                } else {
                    parsed
                        .lines
                        .last()
                        .map(|l| l.start_ms.saturating_add(l.duration_ms).saturating_add(3000))
                        .unwrap_or(0)
                };
                return Some((parsed, dur, stem));
            }
        }
        None
    }

    /// Strict exact-stem lookup for QQ Music `_qmts.qrc` companion translations — NEVER fuzzy-scans
    /// unrelated songs' translations!
    fn find_tr_exact_stem(&mut self, root: &Path, stem: &str) -> Option<Arc<ParsedLyric>> {
        self.ensure_fresh(root, false);
        let path = self
            .tr_files
            .iter()
            .find(|f| f.stem == stem)
            .map(|f| f.path.clone())?;
        self.read_cached(&path)
    }

    /// Strict-scored translation lookup used ONLY as companion to a user-provided manual `.lrc`.
    fn find_tr_for_manual(&mut self, root: &Path, q: &QueryKeys) -> Option<Arc<ParsedLyric>> {
        self.ensure_fresh(root, false);
        let mut best: Option<(i32, SystemTime, PathBuf)> = None;
        for item in &self.tr_files {
            if let Some(score) = item.score(q) {
                if score >= 170 {
                    let take = best
                        .as_ref()
                        .map(|b| score > b.0 || (score == b.0 && item.mtime > b.1))
                        .unwrap_or(true);
                    if take {
                        best = Some((score, item.mtime, item.path.clone()));
                    }
                }
            }
        }
        let (_, _, path) = best?;
        self.read_cached(&path)
    }
}

static LYRICS_INDEX: OnceLock<Mutex<LyricsIndex>> = OnceLock::new();

fn lyrics_index() -> &'static Mutex<LyricsIndex> {
    LYRICS_INDEX.get_or_init(|| Mutex::new(LyricsIndex::new()))
}

pub fn invalidate_lyrics_index() {
    if let Ok(mut idx) = lyrics_index().lock() {
        idx.mark_dirty();
    }
}

/// Zero-CPU Win32 directory watcher on QQ Music's `QQMusicLyricNew` cache folder.
/// Immediately marks `LyricsIndex` dirty and notifies the lyrics worker whenever QQ Music writes
/// a new main `.qrc` or late-arriving `_qmts.qrc` translation!
#[cfg(windows)]
pub fn spawn_lyrics_dir_watcher<F>(on_change: F)
where
    F: Fn() + Send + 'static,
{
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::Storage::FileSystem::{
        FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    };
    use windows::Win32::System::Threading::WaitForSingleObject;

    let Some(dir) = qq_music_lyric_dir() else {
        return;
    };

    std::thread::Builder::new()
        .name("lyra-lyrics-watcher".into())
        .spawn(move || unsafe {
            let wide: Vec<u16> = dir
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_SIZE
                | FILE_NOTIFY_CHANGE_LAST_WRITE;

            loop {
                if !dir.is_dir() {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }
                let Ok(handle) = FindFirstChangeNotificationW(PCWSTR(wide.as_ptr()), false, filter)
                else {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                };
                if handle.is_invalid() {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }

                loop {
                    let wait = WaitForSingleObject(handle, 0xFFFF_FFFF);
                    if wait != WAIT_OBJECT_0 {
                        break;
                    }
                    // Debounce burst writes (QQ Music often writes _qm.qrc then _qmts.qrc within 150ms)
                    std::thread::sleep(Duration::from_millis(220));
                    while FindNextChangeNotification(handle).is_ok() {
                        if WaitForSingleObject(handle, 0) != WAIT_OBJECT_0 {
                            break;
                        }
                    }
                    invalidate_lyrics_index();
                    on_change();
                }

                let _ = FindCloseChangeNotification(handle);
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .ok();
}

/// Monotonic 1-to-1 two-pointer bilingual translation alignment:
/// - Filters out empty/`//` placeholder lines upfront.
/// - Assigns each translation line at most once (eliminates duplicate-translation collisions!).
/// - Tight tolerance (<= 450ms preferred, up to 900ms bounded by neighbor midpoint).
fn merge_translation(main: &mut [LyricLine], tr_raw: &[LyricLine]) -> bool {
    let tr: Vec<&LyricLine> = tr_raw
        .iter()
        .filter(|t| {
            let s = t.text.trim();
            !s.is_empty() && s != "//" && s != "—" && s != "-"
        })
        .collect();
    if tr.is_empty() || main.is_empty() {
        return false;
    }

    let mut attached = false;
    let mut j = 0usize;
    let n_main = main.len();

    for i in 0..n_main {
        let m_time = main[i].start_ms;
        // Compute safe window bounded by midpoint to previous and next lyric lines
        let max_back = if i > 0 {
            ((m_time - main[i - 1].start_ms) / 2).clamp(250, 900)
        } else {
            900
        };
        let max_fwd = if i + 1 < n_main {
            ((main[i + 1].start_ms - m_time) / 2).clamp(250, 900)
        } else {
            900
        };

        // Advance pointer past translations clearly too early for this line
        while j < tr.len() && tr[j].start_ms < m_time - max_back {
            j += 1;
        }
        if j >= tr.len() {
            break;
        }

        // Pick best unclaimed candidate within [m_time - max_back, m_time + max_fwd]
        let mut best_k: Option<usize> = None;
        let mut best_dist = i64::MAX;
        let mut k = j;
        while k < tr.len() && tr[k].start_ms <= m_time + max_fwd {
            let dist = (tr[k].start_ms - m_time).abs();
            // Prefer not stealing a translation that is much closer to the NEXT main line
            let closer_to_next = if i + 1 < n_main {
                let next_dist = (tr[k].start_ms - main[i + 1].start_ms).abs();
                next_dist + 80 < dist
            } else {
                false
            };
            if !closer_to_next && dist < best_dist {
                best_dist = dist;
                best_k = Some(k);
            }
            k += 1;
        }

        if let Some(chosen) = best_k {
            if best_dist <= 900 {
                main[i].translation = Some(tr[chosen].text.clone());
                attached = true;
                j = chosen + 1; // 1-to-1 claim: never reuse the same translation line twice!
            }
        }
    }
    attached
}

pub fn load_lyrics_for_track_cancelable<F>(
    job: &crate::LyricJob,
    is_cancelled: F,
) -> Option<LyricsPayload>
where
    F: Fn() -> bool,
{
    if is_cancelled() {
        return None;
    }

    let (track_key, track_generation, duration_ms, max_attempts) =
        (&job.track_key, job.gen, job.duration_ms, job.max_attempts);
    let (title, artist, album) = (&job.title, &job.artist, &job.album);
    let query = QueryKeys::build(title, artist, album, duration_ms);

    // 1. User manual override (`%LOCALAPPDATA%\Lyra\lyrics\Artist - Title [- Album].lrc`)
    let manual_dir = data_dir().join("lyrics");
    let safe_artist = safe_filename_part(artist);
    let safe_title = safe_filename_part(title);
    let safe_album = safe_filename_part(album);
    let stems = if !safe_album.is_empty() {
        vec![
            format!("{safe_artist} - {safe_title} - {safe_album}"),
            format!("{safe_artist} - {safe_title}"),
        ]
    } else {
        vec![format!("{safe_artist} - {safe_title}")]
    };

    for manual_stem in &stems {
        if let Some(parsed_main) = read_lyric_file(&manual_dir.join(format!("{manual_stem}.lrc"))) {
            let mut main_lines = parsed_main.lines;
            let manual_tr = read_lyric_file(&manual_dir.join(format!("{manual_stem}.tr.lrc")));
            let qq_tr = if manual_tr.is_none() {
                if let (Some(root), Some(q)) = (qq_music_lyric_dir(), query.as_ref()) {
                    if root.is_dir() {
                        lyrics_index()
                            .lock()
                            .ok()
                            .and_then(|mut idx| idx.find_tr_for_manual(&root, q))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
            let has_tr = manual_tr
                .as_ref()
                .map(|t| merge_translation(&mut main_lines, &t.lines))
                .or_else(|| qq_tr.as_ref().map(|t| merge_translation(&mut main_lines, &t.lines)))
                .unwrap_or(false)
                || main_lines.iter().any(|l| l.translation.is_some());

            let fallback_dur = if duration_ms > 0 {
                duration_ms
            } else {
                main_lines
                    .last()
                    .map(|l| l.start_ms.saturating_add(l.duration_ms).saturating_add(3000))
                    .unwrap_or(0)
            };
            return Some(LyricsPayload {
                track_key: track_key.to_string(),
                track_generation,
                title: title.to_string(),
                artist: artist.to_string(),
                album: album.to_string(),
                source: "本地自定义歌词".to_string(),
                has_translation: has_tr,
                duration_ms: fallback_dur,
                lines: main_lines,
            });
        }
    }

    // 2. QQ Music local QRC cache (instant main publish; zero 220ms wait for non-bilingual songs!)
    let (Some(root), Some(q)) = (qq_music_lyric_dir(), query.as_ref()) else {
        return None;
    };
    if !root.is_dir() {
        return None;
    }

    let attempts = max_attempts.max(1);
    for attempt in 0..attempts {
        if is_cancelled() {
            return None;
        }
        let force_rescan = attempt > 0;
        let found = lyrics_index()
            .lock()
            .ok()
            .and_then(|mut idx| {
                let (main_arc, file_dur, matched_stem) = idx.find_main(&root, q, force_rescan)?;
                let tr_arc = idx.find_tr_exact_stem(&root, &matched_stem);
                Some((main_arc, tr_arc, file_dur))
            });

        if let Some((main_arc, tr_arc, file_dur)) = found {
            if is_cancelled() {
                return None;
            }
            let mut main_lines = main_arc.lines.clone();
            let has_tr = tr_arc
                .as_ref()
                .map(|t| merge_translation(&mut main_lines, &t.lines))
                .unwrap_or(false);
            let source = if main_arc.is_word_synced {
                "QQ音乐 · 逐字 QRC"
            } else {
                "QQ音乐 · 逐行歌词"
            };
            return Some(LyricsPayload {
                track_key: track_key.to_string(),
                track_generation,
                title: title.to_string(),
                artist: artist.to_string(),
                album: album.to_string(),
                source: source.to_string(),
                has_translation: has_tr,
                duration_ms: if duration_ms > 0 { duration_ms } else { file_dur },
                lines: main_lines,
            });
        }

        if attempt + 1 < attempts {
            for _ in 0..7 {
                if is_cancelled() {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score_helper(stem: &str, title: &str, artist: &str, album: &str, dur_ms: i64) -> Option<i32> {
        let q = QueryKeys::build(title, artist, album, dur_ms)?;
        let item = IndexedQrc::from_path(stem.to_string(), PathBuf::new(), SystemTime::UNIX_EPOCH);
        item.score(&q)
    }

    #[test]
    fn utf8_search_windows_preserve_multibyte_text() {
        for n in 0..40 {
            let pad = "x".repeat(n);
            let text = format!("{pad}测试漢字あいうえお🙂🙂🙂🙂🙂🙂🙂🙂🙂");
            let words = parse_qrc_words(&format!("A(0,50){text}(50,70)"), 0, 120);
            assert_eq!(words[1].text, text);
            assert_eq!(unescape_xml_entities(&format!("&amp;{text}")), format!("&{text}"));
            assert_eq!(unescape_xml_entities(&format!("&{text}")), format!("&{text}"));
            assert!(parse_qrc_words(&format!("({text}"), 0, 120).is_empty());
        }
    }

    #[test]
    fn parses_qrc_and_lrc_and_parens() {
        let qrc = r#"<Lyric_1 LyricContent="[1000,1500]甲(1000,500)(啊)乙(2000,500)&#10;[3000,1000]丙(3000,1000)"/>"#;
        let lines = parse_lyrics(qrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "甲(啊)乙");
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[1].text, "丙");

        let lrc = "[00:01.05][00:03.050]Hello\n[01:00.5]World";
        let lrc_lines = parse_lyrics(lrc);
        assert_eq!(lrc_lines.len(), 3);
        assert_eq!(lrc_lines[0].start_ms, 1050);
        assert_eq!(lrc_lines[2].start_ms, 60500);
    }

    #[test]
    fn matches_japanese_multi_artist_with_furigana() {
        let stem = "Daoko (ダヲコ)_米津玄師 (よねづ けんし) - 打上花火 - 289 - 打上花火 (初回限定盤)";
        let score = score_helper(stem, "打上花火", "DAOKO / 米津玄师", "打上花火", 289_000);
        assert!(score.is_some(), "Should match Japanese multi-artist furigana filename");
        assert!(score.unwrap() >= 200);
    }

    #[test]
    fn parses_qrc_with_unescaped_quotes_inside_lyric_content() {
        let qrc = "<QrcInfos><LyricInfo LyricCount=\"1\"><Lyric_1 LyricType=\"1\" LyricContent=\"[143,203]词(143,20)Luke \"(285,20)skywalker\" (306,20)Tsui(326,20)\n[6979,6560]你(6979,232)说(7211,248)\n\"/></LyricInfo></QrcInfos>";
        let lines = parse_lyrics(qrc);
        assert_eq!(lines.len(), 2, "Must not truncate at unescaped double quote");
        assert_eq!(lines[0].text, "词Luke \"skywalker\" Tsui");
        assert_eq!(lines[1].text, "你说");
    }

    #[test]
    fn disambiguates_same_title_by_album_and_rejects_short_title_false_match() {
        let s1 = score_helper("孙燕姿 - 我不难过 - 320 - 2 Her", "我不难过", "孙燕姿", "2 Her", 320_000).unwrap();
        let s2 = score_helper("孙燕姿 - 我不难过 - 320 - 未完成", "我不难过", "孙燕姿", "2 Her", 320_000).unwrap();
        assert!(s1 > s2, "Album match must outscore different album ({s1} vs {s2})");

        // Short 1-char title "听" must NEVER false-match "天下" whose album contains "听"
        let bad = score_helper("张杰 - 天下 - 221 - 明天过后听见", "听", "张杰", "", 221_000);
        assert!(bad.is_none(), "Single-char title must not substring-match unrelated song");

        // Version conflict: studio query must not match Japanese version
        let ver_bad = score_helper("BIGBANG - IF YOU (日文版) - 267 - MADE", "IF YOU", "BIGBANG", "MADE", 267_000);
        assert!(ver_bad.is_none(), "Studio query must reject explicit Japanese version");
    }

    #[test]
    fn same_length_does_not_override_artist_or_live_conflicts() {
        for stem in ["乙歌手 - 月 - 180 - 乙专辑", "甲歌手 - 月 (Live) - 195 - 乙专辑",
                     "甲歌手 - 月 (Acoustic) - 180 - 乙专辑"] {
            assert!(score_helper(stem, "月", "甲歌手", "甲专辑", 180000).is_none());
        }
        assert!(score_helper("甲歌手 - 月 - 180 - 甲专辑", "月", "甲歌手", "甲专辑", 180000).is_some());
    }

    #[test]
    fn monotonic_translation_prevents_duplicate_binding() {
        let mut main = vec![
            LyricLine { start_ms: 10_000, duration_ms: 800, text: "A".into(), translation: None, words: vec![] },
            LyricLine { start_ms: 10_800, duration_ms: 800, text: "B".into(), translation: None, words: vec![] },
        ];
        let tr = vec![
            LyricLine { start_ms: 10_400, duration_ms: 400, text: "译X".into(), translation: None, words: vec![] },
        ];
        assert!(merge_translation(&mut main, &tr));
        let bound_count = main.iter().filter(|l| l.translation.is_some()).count();
        assert_eq!(bound_count, 1, "Single translation line must never be bound to two lyric lines");
    }
}
