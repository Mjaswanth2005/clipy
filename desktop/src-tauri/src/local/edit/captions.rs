//! Captions in the picture: short lines cut from the edited transcript.

use serde::Serialize;
use serde_json::Value;

/// Two lines of about this many Latin letters, like the web's subtitles.
const LINE: f64 = 42.0;
const LONGEST_MS: f64 = 7_000.0;
/// Words have to stay long enough to be read.
const SHORTEST_MS: f64 = 700.0;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cue {
    pub start_ms: f64,
    pub end_ms: f64,
    pub text: String,
}

/// The captions of the edited video. `segments` are already on its clock.
/// `whole` says that a line was never spoken, so it is no caption.
pub(crate) fn cues(segments: &[Value], whole: impl Fn(&str) -> bool) -> Vec<Cue> {
    let mut out: Vec<Cue> = Vec::new();
    for segment in segments {
        let (Some(start), Some(end), Some(text)) = (segment["startMs"].as_f64(), segment["endMs"].as_f64(), segment["text"].as_str()) else {
            continue;
        };
        if whole(text) || end <= start {
            continue;
        }
        let words = super::remap::split_words(text.trim());
        let width: Vec<f64> = words.iter().map(|w| wide(w)).collect();
        let total: f64 = width.iter().sum();
        if total <= 0.0 {
            continue;
        }
        let parts = (total / (LINE * 2.0)).ceil().max(((end - start) / LONGEST_MS).ceil()).max(1.0);
        // Even parts read better than a full one and a single word.
        let (each, mut done, mut from, mut line) = (total / parts, 0.0, start, String::new());
        let mut full = each;
        for (i, (word, width)) in words.iter().zip(&width).enumerate() {
            line += word;
            done += width;
            let last = i + 1 == words.len();
            let sentence = word.trim_end().ends_with(['.', '?', '!', '。', '？', '！', '।']) && done > full - each * 0.45;
            if last || sentence || done + width * 0.5 >= full {
                let to = start + (end - start) * done / total;
                let text = line.split_whitespace().collect::<Vec<_>>().join(" ");
                if !text.is_empty() {
                    out.push(Cue { start_ms: from, end_ms: to, text });
                }
                (from, full) = (to, (done + each).min(total));
                line.clear();
            }
        }
    }
    out.sort_by(|a, b| a.start_ms.total_cmp(&b.start_ms));
    for i in 0..out.len() {
        let next = out.get(i + 1).map_or(f64::MAX, |n| n.start_ms);
        out[i].end_ms = out[i].end_ms.max(out[i].start_ms + SHORTEST_MS).min(next);
    }
    out.retain(|cue| cue.end_ms > cue.start_ms);
    out
}

/// About how much room a word takes, in Latin letters.
fn wide(text: &str) -> f64 {
    text.chars().map(|c| if matches!(c as u32, 0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFF60) { 2.0 } else { 1.0 }).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_long_sentence_becomes_even_captions_in_order() {
        let text = "This is the page where every order of the day shows up, and when somebody asks for their money back you press the button on the right and wait until it turns green.";
        let cues = cues(&[json!({"startMs": 1_000, "endMs": 11_000, "text": text})], |_| false);
        assert!(cues.len() >= 2 && cues.len() <= 3, "{cues:?}");
        assert_eq!(cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join(" "), text);
        for pair in cues.windows(2) {
            assert!(pair[0].end_ms <= pair[1].start_ms + 0.001);
        }
        assert!(cues.iter().all(|c| c.text.chars().count() <= 90 && c.end_ms - c.start_ms <= 7_500.0), "{cues:?}");
        assert!((cues.last().unwrap().end_ms - 11_000.0).abs() < 1.0);
    }

    #[test]
    fn notes_are_no_captions_and_a_short_word_stays_readable() {
        let cues = cues(
            &[
                json!({"startMs": 0, "endMs": 200, "text": "Hi."}),
                json!({"startMs": 5_000, "endMs": 6_000, "text": "[note] opened the page"}),
                json!({"startMs": 6_000, "endMs": 6_100, "text": "One"}),
                json!({"startMs": 6_300, "endMs": 7_000, "text": "two"}),
            ],
            |text| text.starts_with("[note]"),
        );
        let seen: Vec<_> = cues.iter().map(|c| (c.start_ms, c.end_ms, c.text.as_str())).collect();
        assert_eq!(seen, [(0.0, 700.0, "Hi."), (6_000.0, 6_300.0, "One"), (6_300.0, 7_000.0, "two")]);
    }

    #[test]
    fn languages_without_spaces_are_split_too() {
        let text = "これは注文のページです。ここですべての注文を見ることができます。返金ボタンを押しても何も起こりませんでした。もう一度押してみます。";
        let cues = cues(&[json!({"startMs": 0, "endMs": 9_000, "text": text})], |_| false);
        assert!(cues.len() >= 2, "{cues:?}");
        assert_eq!(cues.iter().map(|c| c.text.as_str()).collect::<String>(), text);
    }
}
