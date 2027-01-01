//! Moves what Clipy knows about a recording (its words, clicks and moments)
//! onto the edited video, and leaves out what was cut. The edited recording's
//! files must never still say something its video no longer shows.

use serde_json::Value;

use super::plan::{without, Plan, Span};
use super::words::Word;

/// A transcript segment's words are placed by the words a speech model heard
/// when their times are within this of each other.
const SAME_WORD_MS: f64 = 1_500.0;
const SHORT_WORD_MS: f64 = 160.0;

/// The segments of the edited video. `speech` is where somebody talks in the
/// original, `heard` the words a speech model placed (empty when it was not
/// asked). A segment that is `whole` was never spoken (an agent's note), so
/// it stays or goes in one piece. Also returns whether it had to guess, for
/// any sentence, which of its words were cut.
pub(crate) fn segments(
    segments: &[Value],
    plan: &Plan,
    speech: &[Span],
    heard: &[Word],
    whole: impl Fn(&str) -> bool,
) -> (Vec<Value>, bool) {
    let cuts = plan.cuts();
    let mut guessed = false;
    let moved = segments
        .iter()
        .filter_map(|segment| {
            let span = Span { start_ms: segment["startMs"].as_u64()?, end_ms: segment["endMs"].as_u64()? };
            let text = segment["text"].as_str()?;
            let mut out = segment.clone();
            let (mut start, mut end) = (span.start_ms as f64, span.end_ms as f64);
            if whole(text) {
                plan.place(start)?;
            } else if cuts.iter().any(|cut| cut.overlap_ms(&span) == span.len_ms().max(1)) {
                return None;
            } else if cuts.iter().any(|cut| cut.overlap_ms(&span) > 0) {
                let words = place_words(text, span, speech, heard);
                // Only a cut into the voice can take words. The guess can also
                // be wrong when it keeps them all.
                let voice = without(speech, &cuts);
                let cut_ms = said_ms(speech, &span).saturating_sub(said_ms(&voice, &span));
                guessed |= words.iter().any(|w| !w.known) && (cut_ms > 0 || said_ms(speech, &span) == 0);
                let kept: Vec<&Placed> = words.iter().filter(|w| plan.place(w.middle).is_some()).collect();
                let (first, last) = (kept.first()?, kept.last()?);
                if kept.len() < words.len() {
                    start = start.max(first.start);
                    end = end.min(last.end).max(start);
                    out["text"] = kept.iter().map(|w| w.text).collect::<String>().trim().into();
                }
            }
            let (from, to) = (plan.place_or_seam(start), plan.place_or_seam(end));
            out["startMs"] = (from.round() as u64).into();
            out["endMs"] = (to.max(from).round() as u64).into();
            Some(out)
        })
        .collect();
    (moved, guessed)
}

fn said_ms(speech: &[Span], span: &Span) -> u64 {
    speech.iter().map(|s| s.overlap_ms(span)).sum()
}

struct Placed<'t> {
    /// With the space that follows it.
    text: &'t str,
    start: f64,
    /// Decides whether the word stays.
    middle: f64,
    end: f64,
    /// A speech model said when.
    known: bool,
}

/// Text as words, each with the space after it. Scripts written without
/// spaces are split by character.
pub(super) fn split_words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut from = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        let Some((at, next)) = chars.peek().copied() else {
            break;
        };
        let unspaced = |c: char| matches!(c as u32, 0x0E00..=0x0EFF | 0x3040..=0x30FF | 0x3400..=0x9FFF | 0xF900..=0xFAFF);
        if (c.is_whitespace() && !next.is_whitespace()) || (unspaced(c) && unspaced(next)) {
            words.push(&text[from..at]);
            from = at;
        }
    }
    if from < text.len() {
        words.push(&text[from..]);
    }
    words
}

pub(super) fn bare(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// One word of a sentence, and when it was said.
pub(super) struct Said {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

pub(super) fn said(text: &str, span: Span, speech: &[Span], heard: &[Word]) -> Vec<Said> {
    place_words(text, span, speech, heard)
        .into_iter()
        .map(|w| Said { text: w.text.trim().to_string(), start: w.start, end: w.end })
        .collect()
}

/// When each word of a sentence was said. A sentence only has a start and an
/// end, so its words are spread over the time somebody talks in it, longer
/// words longer; the ones a speech model heard then get the time it gave.
fn place_words<'t>(text: &'t str, span: Span, speech: &[Span], heard: &[Word]) -> Vec<Placed<'t>> {
    let words = split_words(text);
    let talk = talking_time(span, speech, heard);
    let total: u64 = talk.iter().map(Span::len_ms).sum();
    let letters: Vec<f64> = words.iter().map(|w| w.trim().chars().count().max(1) as f64 + 1.0).collect();
    let sum: f64 = letters.iter().sum();
    let at = |share: f64| {
        let mut left = share * total as f64;
        for part in &talk {
            if left <= part.len_ms() as f64 {
                return part.start_ms as f64 + left;
            }
            left -= part.len_ms() as f64;
        }
        span.end_ms as f64
    };
    let mut before = 0.0;
    let mut placed: Vec<Placed> = words
        .iter()
        .zip(&letters)
        .map(|(text, letters)| {
            let place = Placed {
                text,
                start: at(before / sum),
                middle: at((before + letters / 2.0) / sum),
                end: at((before + letters) / sum),
                known: bare(text).is_empty(),
            };
            before += letters;
            place
        })
        .collect();
    let mut next = heard.partition_point(|w| w.end_ms + 500 < span.start_ms);
    for word in &mut placed {
        let wanted = bare(word.text);
        let same = heard[next..]
            .iter()
            .take_while(|h| h.start_ms < span.end_ms + 500)
            .position(|h| !wanted.is_empty() && bare(&h.text) == wanted && (h.start_ms as f64 - word.start).abs() < SAME_WORD_MS);
        if let Some(offset) = same {
            let found = &heard[next + offset];
            // A model only says where a short word starts.
            let length = (found.end_ms.saturating_sub(found.start_ms) as f64).max(SHORT_WORD_MS);
            word.start = in_speech(found.start_ms as f64, length, speech);
            word.middle = word.start + length / 2.0;
            word.end = word.start + length;
            word.known = true;
            next += offset + 1;
        }
    }
    placed
}

/// A model can place a word up to a quarter of a second into the pause beside
/// it. The word belongs to the nearest speech, or it would go with the pause.
fn in_speech(start: f64, length: f64, speech: &[Span]) -> f64 {
    const FAR_MS: f64 = 500.0;
    let next = speech.partition_point(|s| (s.end_ms as f64) <= start);
    let after = speech.get(next).map(|s| (s.start_ms as f64 - start, s.start_ms as f64));
    if after.is_some_and(|(away, _)| away <= 0.0) {
        return start;
    }
    let before = next.checked_sub(1).map(|p| (start - speech[p].end_ms as f64, speech[p].end_ms as f64 - length));
    [before, after]
        .into_iter()
        .flatten()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(away, _)| *away <= FAR_MS)
        .map_or(start, |(_, place)| place)
}

/// Where the words of the transcript are said: not the pauses, and not the
/// "um"s, which the transcript leaves out.
fn talking_time(span: Span, speech: &[Span], heard: &[Word]) -> Vec<Span> {
    let inside: Vec<Span> = speech
        .iter()
        .filter(|s| s.overlap_ms(&span) > 0)
        .map(|s| Span { start_ms: s.start_ms.max(span.start_ms), end_ms: s.end_ms.min(span.end_ms) })
        .collect();
    let fillers: Vec<Span> = heard
        .iter()
        .filter(|w| w.filler)
        .map(|w| Span { start_ms: w.start_ms, end_ms: w.end_ms.max(w.start_ms + 200) })
        .collect();
    let talk = without(&inside, &fillers);
    if talk.is_empty() {
        vec![span]
    } else {
        talk
    }
}

/// "1200 ms: No audio here." at its new time. A note about a part that was
/// cut moves to the cut: it can be the reason there is no transcript.
pub(crate) fn gaps(gaps: &[String], plan: &Plan) -> Vec<String> {
    gaps.iter()
        .map(|gap| match gap.split_once(" ms:") {
            Some((ms, rest)) if ms.parse::<u64>().is_ok() => {
                let at = plan.place_or_seam(ms.parse::<u64>().unwrap_or(0) as f64);
                format!("{} ms:{rest}", at.round() as u64)
            }
            _ => gap.clone(),
        })
        .collect()
}

/// The pointer and key evidence of the edited video.
pub(crate) fn interactions(source: &Value, plan: &Plan) -> Value {
    let mut out = source.clone();
    if let Some(events) = source["events"].as_array() {
        out["events"] = events_in(events, plan).into();
    }
    if let Some(clicks) = source["click_elements"].as_array() {
        out["click_elements"] = clicks.iter().filter_map(|c| moved(c, plan)).collect::<Vec<_>>().into();
    }
    if let Some(samples) = source["capture_timeline"].as_array() {
        out["capture_timeline"] = latest_states(samples, plan).into();
    }
    out
}

fn time_of(value: &Value) -> Option<f64> {
    value["time_ms"].as_f64().filter(|t| t.is_finite())
}

fn at(value: &Value, ms: f64) -> Value {
    let mut out = value.clone();
    out["time_ms"] = ms.into();
    out
}

fn moved(value: &Value, plan: &Plan) -> Option<Value> {
    Some(at(value, plan.place(time_of(value)?)?))
}

/// Where a window was: the last sample inside a cut still holds after it.
fn latest_states(samples: &[Value], plan: &Plan) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for sample in samples {
        let Some(time) = time_of(sample) else { continue };
        let place = plan.place_or_seam(time);
        if plan.place(time).is_none() {
            if let Some(last) = out.last_mut().filter(|last| time_of(last) == Some(place)) {
                *last = at(sample, place);
                continue;
            }
        }
        out.push(at(sample, place));
    }
    out
}

/// A button, a key or the pen that goes down in a kept part and up in a cut
/// one is let go at the cut; one that goes down in a cut never went down.
fn events_in(events: &[Value], plan: &Plan) -> Vec<Value> {
    let mut held: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for event in events {
        let Some(time) = time_of(event) else { continue };
        let kind = event["kind"].as_str().unwrap_or("");
        let place = plan.place(time);
        let (name, goes_down) = match kind {
            "down" | "up" => (format!("button {}", event["button"]), kind == "down"),
            "key_down" | "key_up" => (format!("key {}", event["key_code"]), kind == "key_down"),
            "annotation" => ("pen".to_string(), event["active"].as_bool().unwrap_or(false)),
            _ => {
                out.extend(place.map(|ms| at(event, ms)));
                continue;
            }
        };
        if goes_down {
            if let Some(ms) = place {
                held.insert(name);
                out.push(at(event, ms));
            }
        } else if held.remove(&name) {
            out.push(at(event, plan.place_or_seam(time)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn span(start_ms: u64, end_ms: u64) -> Span {
        Span { start_ms, end_ms }
    }

    fn word(start_ms: u64, text: &str) -> Word {
        Word::new(start_ms, start_ms + 80, text.into(), true)
    }

    fn segment(start: u64, end: u64, text: &str) -> Value {
        json!({"startMs": start, "endMs": end, "text": text})
    }

    #[test]
    fn a_pause_that_goes_takes_no_words_with_it() {
        // "open the settings" [3 s pause] "then save"
        let source = [segment(1_000, 7_000, "Open the settings, then save.")];
        let speech = [span(1_000, 2_600), span(5_800, 7_000)];
        let plan = Plan::new(&[span(2_850, 5_600)], 10_000).unwrap();
        let (moved, guessed) = segments(&source, &plan, &speech, &[], |_| false);
        assert_eq!(moved, [segment(1_000, 4_250, "Open the settings, then save.")]);
        assert!(!guessed);
    }

    #[test]
    fn an_um_that_goes_takes_no_words_with_it() {
        let source = [segment(1_000, 3_000, "Open the settings.")];
        let speech = [span(1_000, 3_000)];
        let heard = [word(1_000, "Open"), word(1_250, "um,"), word(1_800, "the"), word(2_100, "settings.")];
        let plan = Plan::new(&[span(1_230, 1_760)], 10_000).unwrap();
        let (moved, guessed) = segments(&source, &plan, &speech, &heard, |_| false);
        assert_eq!(moved[0]["text"], "Open the settings.");
        assert!(!guessed);
    }

    #[test]
    fn a_word_a_model_heard_too_early_stays_with_its_speech() {
        // "So" starts at 1860 after a soft "s"; the model says 1520.
        let source = [segment(1_600, 3_400, "So, this is it.")];
        let speech = [span(1_860, 3_300)];
        let heard = [word(1_520, "So"), word(2_300, "this"), word(2_600, "is"), word(3_350, "it.")];
        let plan = Plan::new(&[span(0, 1_660), span(3_500, 9_000)], 10_000).unwrap();
        let (moved, guessed) = segments(&source, &plan, &speech, &heard, |_| false);
        assert_eq!(moved[0]["text"], "So, this is it.");
        assert!(!guessed);
    }

    #[test]
    fn words_that_were_cut_leave_the_transcript() {
        let source = [
            segment(0, 1_000, "The password is"),
            segment(1_000, 3_000, "hunter two and"),
            segment(3_000, 6_000, "here is the page we need"),
        ];
        let speech = [span(0, 6_000)];
        let plan = Plan::new(&[span(960, 3_950)], 10_000).unwrap();
        let (moved, guessed) = segments(&source, &plan, &speech, &[], |_| false);
        assert!(guessed);
        let text: Vec<&str> = moved.iter().filter_map(|s| s["text"].as_str()).collect();
        assert_eq!(text, ["The password is", "the page we need"]);
        assert_eq!(moved[1]["endMs"], 3_010);
    }

    #[test]
    fn the_times_a_model_heard_win_over_the_guess() {
        // A pause for breath the sound does not show: the guess would leave
        // "secret" in.
        let source = [segment(0, 10_000, "one two secret four")];
        let speech = [span(0, 10_000)];
        let plan = Plan::new(&[span(3_300, 4_500)], 10_000).unwrap();
        let (moved, guessed) = segments(&source, &plan, &speech, &[], |_| false);
        assert_eq!(moved[0]["text"], "one two secret four");
        assert!(guessed, "it kept a word that is cut, and must say that it may have");
        let heard = [word(100, "One"), word(2_000, "two,"), word(3_600, "secret"), word(8_000, "four.")];
        let (moved, guessed) = segments(&source, &plan, &speech, &heard, |_| false);
        assert_eq!(moved[0]["text"], "one two four");
        assert!(!guessed);
    }

    #[test]
    fn a_note_stays_or_goes_whole() {
        let source = [segment(1_000, 5_000, "Note: open the page"), segment(6_000, 6_500, "Note: gone")];
        let plan = Plan::new(&[span(2_000, 6_200)], 10_000).unwrap();
        let (moved, guessed) = segments(&source, &plan, &[], &[], |t| t.starts_with("Note"));
        assert_eq!(moved, [segment(1_000, 2_000, "Note: open the page")]);
        assert!(!guessed);
    }

    #[test]
    fn words_split_without_spaces_too() {
        assert_eq!(split_words("Hi there,  you"), ["Hi ", "there,  ", "you"]);
        assert_eq!(split_words("設定を開く"), ["設", "定", "を", "開", "く"]);
        assert!(split_words("").is_empty());
    }

    #[test]
    fn notes_about_gaps_move() {
        let plan = Plan::new(&[span(0, 1_000), span(4_000, 6_000)], 10_000).unwrap();
        let notes = ["0 ms: No key, then Retry.".to_string(), "7000 ms: lost".into(), "odd".into()];
        assert_eq!(gaps(&notes, &plan), ["0 ms: No key, then Retry.", "4000 ms: lost", "odd"]);
    }

    #[test]
    fn clicks_in_a_cut_leave_and_the_rest_move() {
        let source = json!({"sample_hz": 60, "events": [
            {"kind": "down", "time_ms": 500.0, "button": 1},
            {"kind": "up", "time_ms": 1_500.0, "button": 1},
            {"kind": "down", "time_ms": 1_600.0, "button": 1},
            {"kind": "move", "time_ms": 1_700.0},
            {"kind": "up", "time_ms": 2_200.0, "button": 1},
            {"kind": "annotation", "time_ms": 900.0, "active": true},
            {"kind": "annotation", "time_ms": 1_900.0, "active": false},
            {"kind": "move", "time_ms": 3_000.0},
        ], "click_elements": [{"time_ms": 1_600.0, "label": "Delete"}, {"time_ms": 3_000.0, "label": "Save"}],
        "capture_timeline": [{"time_ms": 0.0, "x": 1}, {"time_ms": 1_200.0, "x": 2}, {"time_ms": 1_800.0, "x": 3}, {"time_ms": 2_500.0, "x": 4}]});
        let plan = Plan::new(&[span(1_000, 2_000)], 5_000).unwrap();
        let out = interactions(&source, &plan);
        assert_eq!(out["sample_hz"], 60);
        assert_eq!(out["events"], json!([
            {"kind": "down", "time_ms": 500.0, "button": 1},
            {"kind": "up", "time_ms": 1_000.0, "button": 1},
            {"kind": "annotation", "time_ms": 900.0, "active": true},
            {"kind": "annotation", "time_ms": 1_000.0, "active": false},
            {"kind": "move", "time_ms": 2_000.0},
        ]));
        assert_eq!(out["click_elements"], json!([{"time_ms": 2_000.0, "label": "Save"}]));
        let places: Vec<_> = out["capture_timeline"].as_array().unwrap().iter().map(|s| (s["time_ms"].as_f64().unwrap(), s["x"].as_i64().unwrap())).collect();
        assert_eq!(places, [(0.0, 1), (1_000.0, 3), (1_500.0, 4)]);
        assert_eq!(interactions(&Value::Null, &plan), Value::Null);
    }
}
