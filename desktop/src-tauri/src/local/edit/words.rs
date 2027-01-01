//! Which of the words a speech model heard are only "um", and where to cut
//! them out.
//!
//! The saved transcript cannot say: most engines leave these words out, and
//! Clipy takes out the rest. So the edit screen asks the downloaded speech
//! model again and keeps every word it hears. A model gives a word's time to
//! within about a tenth of a second, which is not good enough to cut at, so
//! each cut moves to the quietest point nearby.

use super::plan::Span;
use super::sound::Heard;

/// One word as it was said, "um" included.
#[derive(Clone, Debug)]
pub(crate) struct Word {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// Only an "um".
    pub filler: bool,
}

impl Word {
    /// `english`: the recording is known to be in English.
    pub(crate) fn new(start_ms: u64, end_ms: u64, text: String, english: bool) -> Self {
        let filler = is_filler(&text, english);
        Self { start_ms, end_ms, text, filler }
    }
}

/// How early and how late a model's time for a word can be. Measured on 800
/// words that follow a pause: 95 in 100 are inside this.
const EARLY_MS: u64 = 120;
const LATE_MS: u64 = 230;
/// Left between the words around an "um" that is gone.
const KEEP_BESIDE_MS: u64 = 120;
/// A longer pause beside an "um" is a pause of its own, which stays unless
/// pauses are cut too.
const OWN_PAUSE_MS: u64 = 500;
/// The soft end of the "um" itself.
const TAIL_MS: u64 = 60;
/// A stretch of voice longer than this holds more than one "um".
const ONE_FILLER_MS: u64 = 520;
/// Nobody says "um" for longer. A model that hears one over a longer stretch
/// has missed what else is there.
const MAX_FILLER_MS: u64 = 1_600;

/// In English, the words the web editor takes out (`FILLER` in
/// `lib/videoEdit.ts`). In other languages only sounds that are no word
/// anywhere: "um" is "a" in Portuguese, and "er" is "he" in German.
fn is_filler(text: &str, english: bool) -> bool {
    let word: String = text.chars().filter(|c| c.is_alphabetic()).flat_map(char::to_lowercase).collect();
    if text.chars().any(|c| c.is_numeric()) || text.contains('-') {
        return false;
    }
    let mut letters = word.chars().peekable();
    // "ummm" and "uhhh" are the same word, held longer.
    let mut short = String::new();
    while let Some(c) = letters.next() {
        short.push(c);
        while letters.peek() == Some(&c) {
            letters.next();
        }
    }
    let sound = matches!(short.as_str(), "uhm" | "hm" | "m" | "euh" | "äh" | "ähm" | "öh" | "öhm");
    let english_only = matches!(short.as_str(), "um" | "uh" | "er" | "erm" | "ah");
    (sound || (english && english_only))
        // A spelled-out "M".
        && (word != "m")
        // "Err" is a word.
        && (word != "err")
}

/// The parts to cut so that no "um" is heard.
pub(crate) fn filler_cuts(words: &[Word], heard: &Heard) -> Vec<Span> {
    let mut cuts = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if !words[i].filler {
            i += 1;
            continue;
        }
        let first = i;
        while i + 1 < words.len() && words[i + 1].filler && words[i + 1].start_ms < words[i].start_ms + 1_000 {
            i += 1;
        }
        let before = first.checked_sub(1).map(|p| &words[p]);
        let after = words.get(i + 1);
        cuts.extend(cut_around(before, words[first].start_ms, words[i].start_ms, after, heard));
        i += 1;
    }
    cuts
}

/// `None` when the "um" runs into its neighbours with no quiet point to cut
/// at: an "um" that stays is better than half a word.
fn cut_around(before: Option<&Word>, first: u64, last: u64, after: Option<&Word>, heard: &Heard) -> Option<Span> {
    let earliest = before.map_or(0, |w| w.start_ms + 80).max(first.saturating_sub(LATE_MS));
    let onset = heard.speech.iter().position(|r| (earliest..=first + EARLY_MS).contains(&r.start_ms));
    let start = match onset {
        Some(run) => {
            let onset = heard.speech[run].start_ms;
            let quiet_from = run.checked_sub(1).map_or(0, |p| heard.speech[p].end_ms);
            let gap = onset - quiet_from;
            if gap > OWN_PAUSE_MS {
                onset.saturating_sub(TAIL_MS)
            } else {
                quiet_from + gap.min(KEEP_BESIDE_MS)
            }
        }
        None => heard.dip(earliest.max(first.saturating_sub(EARLY_MS)), first + EARLY_MS)?,
    };
    let from = start.max(first.saturating_sub(EARLY_MS));
    let run = heard.speech.iter().position(|r| r.end_ms > last.max(from) + 60)?;
    let voice_end = heard.speech[run].end_ms;
    // The next word may hide in the same stretch of voice.
    let alone = match after {
        None => true,
        Some(next) => next.start_ms > voice_end + LATE_MS || (next.start_ms + EARLY_MS > voice_end && voice_end < from + ONE_FILLER_MS + last - first),
    };
    let end = if !alone {
        let next = after.map_or(voice_end, |w| w.start_ms);
        heard.dip(last.max(from) + 100, (next + EARLY_MS / 2).min(voice_end))?
    } else {
        match heard.speech.get(run + 1) {
            Some(next) if next.start_ms - voice_end <= OWN_PAUSE_MS => {
                next.start_ms - (next.start_ms - voice_end).min(KEEP_BESIDE_MS)
            }
            _ => voice_end + TAIL_MS,
        }
    };
    let cut = Span { start_ms: start, end_ms: end.min(heard.duration_ms) };
    (cut.end_ms > cut.start_ms + 60 && cut.len_ms() <= MAX_FILLER_MS + last - first).then_some(cut)
}

#[cfg(test)]
mod tests {
    use super::super::sound::tests::room;
    use super::*;

    fn words(list: &[(u64, &str)]) -> Vec<Word> {
        list.iter().map(|(at, text)| Word::new(*at, at + 80, text.to_string(), true)).collect()
    }

    #[test]
    fn only_hesitations_are_fillers() {
        for text in ["um", "Um,", "uh...", "Uhm", "ummm", "UHH", "er,", "erm", "ah", "hmm", "Mm", "ähm", "euh"] {
            assert!(is_filler(text, true), "{text}");
        }
        for text in ["like", "so", "a", "I", "M", "HM5", "err", "hum", "mm-hmm", "uh-huh", "her", "am", "", "?"] {
            assert!(!is_filler(text, true), "{text}");
        }
        for text in ["um", "er", "ah", "uh"] {
            assert!(!is_filler(text, false), "{text} is a word in some language");
        }
        assert!(is_filler("ähm", false) && is_filler("Hmm", false));
    }

    #[test]
    fn an_um_between_pauses_goes_with_most_of_them() {
        // "so" until 1000, "um" 1300 to 1700, "then" from 2000.
        let heard = Heard::new(&room(4_000, &[(100, 1_000), (1_300, 1_700), (2_000, 3_900)]));
        // The model is a little off, as it always is.
        let cuts = filler_cuts(&words(&[(300, "so"), (1_250, "um"), (2_120, "then")]), &heard);
        assert_eq!(cuts.len(), 1);
        assert!(cuts[0].start_ms.abs_diff(1_120) <= 20 && cuts[0].end_ms.abs_diff(1_880) <= 20, "{cuts:?}");
    }

    #[test]
    fn a_long_pause_beside_an_um_is_left_alone() {
        let heard = Heard::new(&room(9_000, &[(100, 1_000), (3_000, 3_400), (7_000, 8_900)]));
        let cuts = filler_cuts(&words(&[(300, "so"), (3_000, "um"), (7_050, "then")]), &heard);
        assert_eq!(cuts.len(), 1);
        assert!(cuts[0].start_ms >= 2_900 && cuts[0].end_ms <= 3_500, "{cuts:?}");
    }

    #[test]
    fn an_um_with_no_quiet_point_beside_it_stays() {
        let heard = Heard::new(&room(4_000, &[(100, 3_900)]));
        assert!(filler_cuts(&words(&[(300, "so"), (1_250, "um"), (1_600, "then")]), &heard).is_empty());
    }

    #[test]
    fn the_first_and_the_last_word_can_be_an_um() {
        let heard = Heard::new(&room(5_000, &[(200, 600), (900, 3_000), (3_300, 3_700)]));
        let cuts = filler_cuts(&words(&[(210, "Um"), (950, "hello"), (3_320, "uh"), (3_600, "um")]), &heard);
        assert_eq!(cuts.len(), 2, "{cuts:?}");
        assert!(cuts[0].end_ms.abs_diff(780) <= 20, "{cuts:?}");
        assert!(cuts[1].start_ms.abs_diff(3_120) <= 20 && cuts[1].end_ms.abs_diff(3_760) <= 20, "{cuts:?}");
    }
}
