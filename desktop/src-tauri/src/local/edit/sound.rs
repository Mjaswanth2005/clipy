//! What the sound of a recording says about where nothing is said, and where
//! somebody only says "um". Pure arithmetic on 16 kHz mono samples: no model,
//! no network and no transcript, so it works for every recording, in any
//! language, on any computer.

use super::plan::Span;

pub(crate) const RATE: usize = 16_000;
/// One reading every 10 ms.
const HOP: usize = RATE / 100;
const HOP_MS: u64 = 10;
/// Digital silence, and anything below it.
const FLOOR_DB: f32 = -90.0;

/// A pause shorter than this is part of how people talk.
const MIN_PAUSE_MS: u64 = 700;
/// Left of a pause after the last word: a word fades out slower than it
/// starts, so this side keeps more.
const KEEP_AFTER_SPEECH_MS: u64 = 250;
const KEEP_BEFORE_SPEECH_MS: u64 = 200;
/// Speech must be at least this much louder than the room, or the recording
/// has no pauses that can be told apart (music, a fan as loud as the voice).
const MIN_RANGE_DB: f32 = 12.0;
/// A sound shorter than this that stands alone is a key or a mouse button.
const MIN_SPEECH_MS: u64 = 90;
/// Gaps inside a word: the closed lips of a "p", between syllables.
const JOIN_MS: u64 = 60;

/// How loud each 10 ms is, and which of them hold speech.
pub(crate) struct Heard {
    db: Vec<f32>,
    /// Runs of speech, in order, not touching each other.
    pub speech: Vec<Span>,
    pub duration_ms: u64,
}

impl Heard {
    pub(crate) fn new(pcm: &[f32]) -> Self {
        let db = loudness(pcm);
        let duration_ms = pcm.len() as u64 * 1000 / RATE as u64;
        let speech = threshold(&db).map_or_else(Vec::new, |t| runs(&db, t, duration_ms));
        Self { db, speech, duration_ms }
    }

    /// The pauses that can go, already shortened so the words beside them
    /// keep their first and last sound.
    pub(crate) fn pauses(&self) -> Vec<Span> {
        if self.speech.is_empty() {
            return Vec::new();
        }
        let mut cuts = Vec::new();
        let mut from = 0;
        for (index, run) in self.speech.iter().enumerate() {
            let keep_before = if index == 0 { 0 } else { KEEP_AFTER_SPEECH_MS };
            push_pause(&mut cuts, from, run.start_ms, keep_before, KEEP_BEFORE_SPEECH_MS);
            from = run.end_ms;
        }
        push_pause(&mut cuts, from, self.duration_ms, KEEP_AFTER_SPEECH_MS, 0);
        cuts
    }

    /// When somebody may be speaking and how loud, on average. Sound that goes
    /// on without a pause has no runs of speech, but can be a voice all the
    /// same. `None` when there is nothing to hear but a room.
    pub(super) fn voice(&self) -> Option<(Vec<Span>, f32)> {
        const ROOM_DB: f32 = -42.0;
        if !self.speech.is_empty() {
            return Some((self.speech.clone(), self.level(&self.speech)?));
        }
        let all = vec![Span { start_ms: 0, end_ms: self.duration_ms }];
        let level = self.level(&all).filter(|db| *db > ROOM_DB)?;
        Some((all, level))
    }

    fn level(&self, spans: &[Span]) -> Option<f32> {
        let said = spans.iter().flat_map(|s| {
            let last = self.db.len();
            &self.db[((s.start_ms / HOP_MS) as usize).min(last)..((s.end_ms / HOP_MS) as usize).min(last)]
        });
        let (sum, count) = said.fold((0.0, 0), |(sum, count), db| (sum + 10_f64.powf(f64::from(*db) / 10.0), count + 1));
        (count > 0).then(|| (10.0 * (sum / f64::from(count)).log10()) as f32)
    }

    /// The first point between two times where the voice clearly dips, as it
    /// does between two words said without a pause.
    pub(super) fn dip(&self, from_ms: u64, to_ms: u64) -> Option<u64> {
        const DEEP_DB: f32 = 4.0;
        const AROUND: usize = 9;
        let to = ((to_ms / HOP_MS) as usize + 1).min(self.db.len());
        ((from_ms / HOP_MS) as usize..to)
            .find(|&i| {
                let peak = |r: std::ops::Range<usize>| self.db[r].iter().copied().fold(f32::MIN, f32::max);
                let beside = i.saturating_sub(2)..(i + 3).min(self.db.len());
                self.db[beside].iter().all(|d| *d >= self.db[i])
                    && peak(i.saturating_sub(AROUND)..i) >= self.db[i] + DEEP_DB
                    && peak((i + 1).min(self.db.len())..(i + 1 + AROUND).min(self.db.len())) >= self.db[i] + DEEP_DB
            })
            .map(|i| i as u64 * HOP_MS + HOP_MS / 2)
    }

    /// Where a cut near `wish` is not heard: between two stretches of voice,
    /// a little away from both, or else at the quietest point in the voice.
    pub(super) fn quietest(&self, from_ms: u64, to_ms: u64, wish_ms: u64) -> u64 {
        /// The soft end of a word is quieter than the voice, and still there.
        const SOFT_MS: u64 = 60;
        let near_voice = |ms: u64, by: u64| self.speech.iter().any(|s| ms + by > s.start_ms && ms < s.end_ms + by);
        let score = |ms: u64| {
            let away = ms.abs_diff(wish_ms);
            if !near_voice(ms, SOFT_MS) {
                (0, 0, away)
            } else if !near_voice(ms, 0) {
                (1, 0, away)
            } else {
                // Readings a listener cannot tell apart count as equal.
                let loudness = self.db.get((ms / HOP_MS) as usize).map_or(0.0, |db| db / 3.0);
                (2, loudness.round() as i32, away)
            }
        };
        (from_ms / HOP_MS..=to_ms / HOP_MS).map(|i| i * HOP_MS).min_by_key(|&ms| score(ms)).unwrap_or(wish_ms)
    }

    /// The loudest reading in each of `buckets` equal parts, 0 to 100, for
    /// the picture of the sound in the edit screen.
    pub(crate) fn peaks(&self, buckets: usize) -> Vec<u8> {
        if self.db.is_empty() || buckets == 0 {
            return Vec::new();
        }
        let top = self.db.iter().copied().fold(FLOOR_DB, f32::max);
        let bottom = (top - 48.0).max(FLOOR_DB);
        let count = buckets.min(self.db.len());
        (0..count)
            .map(|i| {
                let from = i * self.db.len() / count;
                let to = ((i + 1) * self.db.len() / count).max(from + 1);
                let peak = self.db[from..to].iter().copied().fold(FLOOR_DB, f32::max);
                let level = if top <= FLOOR_DB { 0.0 } else { (peak - bottom) / (top - bottom).max(1.0) };
                (level.clamp(0.0, 1.0) * 100.0).round() as u8
            })
            .collect()
    }
}

fn push_pause(cuts: &mut Vec<Span>, from: u64, to: u64, keep_before: u64, keep_after: u64) {
    if to.saturating_sub(from) >= MIN_PAUSE_MS {
        cuts.push(Span { start_ms: from + keep_before, end_ms: to - keep_after });
    }
}

/// RMS of 20 ms around each reading, without the rumble below about 80 Hz (a
/// desk being bumped, mains hum), which is not speech however loud it is.
fn loudness(pcm: &[f32]) -> Vec<f32> {
    let filtered = without_rumble(pcm);
    (0..filtered.len().div_ceil(HOP))
        .map(|i| {
            let from = (i * HOP).saturating_sub(HOP / 2);
            let to = (i * HOP + HOP + HOP / 2).min(filtered.len());
            let part = &filtered[from..to];
            let power = part.iter().map(|s| f64::from(s * s)).sum::<f64>() / part.len().max(1) as f64;
            (10.0 * power.max(1e-12).log10()).max(f64::from(FLOOR_DB)) as f32
        })
        .collect()
}

fn without_rumble(pcm: &[f32]) -> Vec<f32> {
    // Two one-pole high-pass steps at 80 Hz.
    let a = (-2.0 * std::f32::consts::PI * 80.0 / RATE as f32).exp();
    let mut out = pcm.to_vec();
    for _ in 0..2 {
        let (mut last_in, mut last_out) = (0.0_f32, 0.0_f32);
        for sample in &mut out {
            let input = *sample;
            last_out = a * (last_out + input - last_in);
            last_in = input;
            *sample = last_out;
        }
    }
    out
}

/// The level that separates speech from the room, or `None` when there is
/// nothing to separate.
fn threshold(db: &[f32]) -> Option<f32> {
    let mut sorted: Vec<f32> = db.to_vec();
    sorted.sort_by(f32::total_cmp);
    let at = |share: f64| sorted[((sorted.len() - 1) as f64 * share) as usize];
    if sorted.is_empty() {
        return None;
    }
    let loud = at(0.97);
    // A muted microphone reads as digital zero between words, which would
    // put the room far below what a listener calls silent.
    let room = at(0.08).max(loud - 50.0);
    if loud < -60.0 || loud - room < MIN_RANGE_DB {
        return None;
    }
    Some((room + 0.3 * (loud - room)).clamp(room + 6.0, loud - 6.0))
}

/// Speech starts above `level` and goes on until it is 4 dB below it, so a
/// word's soft end belongs to the word.
fn runs(db: &[f32], level: f32, duration_ms: u64) -> Vec<Span> {
    let mut found: Vec<Span> = Vec::new();
    let mut start = None;
    for i in 0..=db.len() {
        let on = i < db.len() && db[i] >= if start.is_some() { level - 4.0 } else { level };
        match (on, start) {
            (true, None) => {
                // The soft start of the word, back to 4 dB below the level.
                let mut from = i;
                while from > 0 && i - from < 8 && db[from - 1] >= level - 4.0 {
                    from -= 1;
                }
                start = Some(from);
            }
            (false, Some(from)) => {
                let span = Span {
                    start_ms: from as u64 * HOP_MS,
                    end_ms: (i as u64 * HOP_MS).min(duration_ms),
                };
                match found.last_mut() {
                    Some(last) if span.start_ms <= last.end_ms + JOIN_MS => last.end_ms = span.end_ms,
                    _ => found.push(span),
                }
                start = None;
            }
            _ => {}
        }
    }
    found.retain(|run| run.len_ms() >= MIN_SPEECH_MS);
    found
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A quiet room, with somebody talking (a hum, as loud as a voice) at
    /// these times.
    pub(in super::super) fn room(ms: u64, voice: &[(u64, u64)]) -> Vec<f32> {
        let mut seed = 7_u32;
        (0..ms as usize * RATE / 1000)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 16) as f32 / 65_536.0 - 0.5;
                let at = i as u64 * 1000 / RATE as u64;
                let on = voice.iter().any(|(from, to)| (*from..*to).contains(&at));
                let wave = (i as f32 * 180.0 * std::f32::consts::TAU / RATE as f32).sin();
                noise * 0.004 + if on { wave * 0.2 } else { 0.0 }
            })
            .collect()
    }

    fn near(found: &[Span], wanted: &[(u64, u64)]) {
        assert_eq!(found.len(), wanted.len(), "{found:?}");
        for (f, (start, end)) in found.iter().zip(wanted) {
            assert!(f.start_ms.abs_diff(*start) <= 30 && f.end_ms.abs_diff(*end) <= 30, "{found:?} is not {wanted:?}");
        }
    }

    #[test]
    fn long_pauses_go_and_short_ones_stay() {
        let heard = Heard::new(&room(12_000, &[(1_500, 3_000), (3_400, 5_000), (8_000, 9_000), (9_600, 11_800)]));
        near(&heard.speech, &[(1_500, 3_000), (3_400, 5_000), (8_000, 9_000), (9_600, 11_800)]);
        // The start, and the three seconds in the middle. Words keep some
        // quiet on both sides.
        near(&heard.pauses(), &[(0, 1_300), (5_250, 7_800)]);
    }

    #[test]
    fn a_mouse_button_does_not_end_a_pause() {
        let heard = Heard::new(&room(8_000, &[(0, 2_000), (4_000, 4_030), (6_000, 8_000)]));
        near(&heard.pauses(), &[(2_250, 5_800)]);
    }

    #[test]
    fn nothing_goes_when_there_is_no_voice_to_tell_apart() {
        assert!(Heard::new(&room(8_000, &[])).pauses().is_empty());
        assert!(Heard::new(&room(8_000, &[(0, 8_000)])).pauses().is_empty());
        assert!(Heard::new(&vec![0.0; 80_000]).pauses().is_empty());
        assert!(Heard::new(&[]).pauses().is_empty());
        assert!(Heard::new(&[]).peaks(100).is_empty());
    }

    #[test]
    fn a_muted_microphone_between_words_is_a_pause() {
        let mut pcm = room(6_000, &[(0, 2_000), (4_000, 6_000)]);
        pcm[2_000 * 16..4_000 * 16].fill(0.0);
        near(&Heard::new(&pcm).pauses(), &[(2_250, 3_800)]);
    }

    #[test]
    fn the_picture_of_the_sound_is_high_where_somebody_talks() {
        let peaks = Heard::new(&room(4_000, &[(1_000, 2_000)])).peaks(8);
        assert_eq!(peaks.len(), 8);
        assert!(peaks[2] > 90 && peaks[3] > 90, "{peaks:?}");
        assert!(peaks[0] < 40 && peaks[6] < 40, "{peaks:?}");
    }
}
