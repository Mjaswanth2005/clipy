//! The list of cuts, and where every time of the original ends up in the
//! edited video. Pure: no files, no video.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// Shorter than this a kept piece is a flash between two cuts, not something
/// anybody can follow.
const MIN_KEEP_MS: u64 = 100;
/// A cut shorter than one frame changes nothing.
const MIN_CUT_MS: u64 = 40;
/// The shortest video an edit may leave.
pub(crate) const MIN_EDITED_MS: u64 = 1_000;

/// Part of a recording: from `start_ms` up to, not including, `end_ms`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Span {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl Span {
    pub(crate) fn len_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    /// How much of `self` lies inside `other`.
    pub(crate) fn overlap_ms(&self, other: &Span) -> u64 {
        self.end_ms.min(other.end_ms).saturating_sub(self.start_ms.max(other.start_ms))
    }
}

/// Spans in order, inside the recording, with the ones that touch joined.
pub(crate) fn normalize(spans: &[Span], duration_ms: u64) -> Vec<Span> {
    let mut sorted: Vec<Span> = spans
        .iter()
        .map(|s| Span { start_ms: s.start_ms.min(duration_ms), end_ms: s.end_ms.min(duration_ms) })
        .filter(|s| s.end_ms > s.start_ms)
        .collect();
    sorted.sort_by_key(|s| (s.start_ms, s.end_ms));
    let mut out: Vec<Span> = Vec::with_capacity(sorted.len());
    for span in sorted {
        match out.last_mut() {
            Some(last) if span.start_ms <= last.end_ms => last.end_ms = last.end_ms.max(span.end_ms),
            _ => out.push(span),
        }
    }
    out
}

/// `spans` with the parts of `keep` taken out of them.
pub(crate) fn without(spans: &[Span], keep: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    for span in spans {
        let mut from = span.start_ms;
        for k in keep.iter().filter(|k| k.overlap_ms(span) > 0) {
            if k.start_ms > from {
                out.push(Span { start_ms: from, end_ms: k.start_ms });
            }
            from = from.max(k.end_ms);
        }
        if span.end_ms > from {
            out.push(Span { start_ms: from, end_ms: span.end_ms });
        }
    }
    out
}

/// What stays of a recording, and when.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Plan {
    pub kept: Vec<Span>,
    pub source_ms: u64,
}

impl Plan {
    pub(crate) fn new(cuts: &[Span], source_ms: u64) -> Result<Self> {
        let cuts: Vec<Span> = normalize(cuts, source_ms)
            .into_iter()
            .filter(|c| c.len_ms() >= MIN_CUT_MS)
            .collect();
        let mut kept = Vec::new();
        let mut from = 0;
        for cut in &cuts {
            kept.push(Span { start_ms: from, end_ms: cut.start_ms });
            from = cut.end_ms;
        }
        kept.push(Span { start_ms: from, end_ms: source_ms });
        kept.retain(|k| k.len_ms() >= MIN_KEEP_MS);
        let plan = Self { kept, source_ms };
        if plan.edited_ms() < MIN_EDITED_MS {
            bail!("Keep at least one second of the recording");
        }
        Ok(plan)
    }

    pub(crate) fn edited_ms(&self) -> u64 {
        self.kept.iter().map(Span::len_ms).sum()
    }

    pub(crate) fn changes_nothing(&self) -> bool {
        self.edited_ms() == self.source_ms
    }

    pub(crate) fn cuts(&self) -> Vec<Span> {
        without(&[Span { start_ms: 0, end_ms: self.source_ms }], &self.kept)
    }

    /// Where a moment of the original is in the edited video, or `None` when
    /// it was cut out.
    pub(crate) fn place(&self, ms: f64) -> Option<f64> {
        let mut before = 0;
        for (index, kept) in self.kept.iter().enumerate() {
            let last = index + 1 == self.kept.len();
            // The end of the recording belongs to its last part.
            let inside = ms >= kept.start_ms as f64
                && (ms < kept.end_ms as f64 || (last && kept.end_ms == self.source_ms && ms <= kept.end_ms as f64));
            if inside {
                return Some(before as f64 + ms - kept.start_ms as f64);
            }
            before += kept.len_ms();
        }
        None
    }

    /// `place`, with a moment that was cut out put where its cut now is.
    pub(crate) fn place_or_seam(&self, ms: f64) -> f64 {
        self.place(ms).unwrap_or_else(|| {
            self.kept.iter().filter(|k| (k.end_ms as f64) <= ms).map(|k| k.len_ms() as f64).sum()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start_ms: u64, end_ms: u64) -> Span {
        Span { start_ms, end_ms }
    }

    #[test]
    fn cuts_are_put_in_order_and_joined() {
        let cuts = [span(5_000, 6_000), span(1_000, 2_000), span(1_500, 2_500), span(9_000, 99_000), span(3, 3)];
        assert_eq!(normalize(&cuts, 10_000), [span(1_000, 2_500), span(5_000, 6_000), span(9_000, 10_000)]);
    }

    #[test]
    fn what_stays_is_what_was_not_cut() {
        let plan = Plan::new(&[span(0, 1_000), span(4_000, 6_000)], 10_000).unwrap();
        assert_eq!(plan.kept, [span(1_000, 4_000), span(6_000, 10_000)]);
        assert_eq!(plan.edited_ms(), 7_000);
        assert_eq!(plan.cuts(), [span(0, 1_000), span(4_000, 6_000)]);
        assert!(Plan::new(&[], 10_000).unwrap().changes_nothing());
    }

    #[test]
    fn a_flash_between_two_cuts_goes_with_them() {
        let plan = Plan::new(&[span(1_000, 2_000), span(2_060, 3_000), span(5_000, 5_020)], 10_000).unwrap();
        assert_eq!(plan.kept, [span(0, 1_000), span(3_000, 10_000)]);
    }

    #[test]
    fn at_least_a_second_must_stay() {
        assert!(Plan::new(&[span(500, 10_000)], 10_000).is_err());
        assert!(Plan::new(&[span(0, u64::MAX)], 10_000).is_err());
        assert!(Plan::new(&[span(1_000, 10_000)], 10_000).is_ok());
    }

    #[test]
    fn times_move_with_their_part() {
        let plan = Plan::new(&[span(0, 1_000), span(4_000, 6_000)], 10_000).unwrap();
        assert_eq!(plan.place(500.0), None);
        assert_eq!(plan.place(1_000.0), Some(0.0));
        assert_eq!(plan.place(3_999.5), Some(2_999.5));
        assert_eq!(plan.place(4_000.0), None);
        assert_eq!(plan.place(6_000.0), Some(3_000.0));
        assert_eq!(plan.place(10_000.0), Some(7_000.0));
        assert_eq!(plan.place_or_seam(500.0), 0.0);
        assert_eq!(plan.place_or_seam(5_000.0), 3_000.0);
        assert_eq!(plan.place_or_seam(7_000.0), 4_000.0);
        let end_cut = Plan::new(&[span(8_000, 10_000)], 10_000).unwrap();
        assert_eq!(end_cut.place(8_000.0), None);
        assert_eq!(end_cut.place_or_seam(9_000.0), 8_000.0);
    }

    #[test]
    fn a_click_keeps_its_part_of_a_pause() {
        let cuts = [span(1_000, 5_000), span(6_000, 7_000)];
        let clicks = [span(2_000, 3_000), span(4_800, 6_200)];
        assert_eq!(without(&cuts, &clicks), [span(1_000, 2_000), span(3_000, 4_800), span(6_200, 7_000)]);
        assert_eq!(without(&cuts, &[span(0, 9_000)]), []);
    }
}
