//! Points a small segmentation model at the person.
//!
//! The model sees a fixed, small picture. Given the whole frame, a person who
//! fills a third of it gets a third of those pixels. Given only the part they
//! are in, they get nearly all of them, and the outline is that much finer.

/// A part of the frame, in frame pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Region {
    pub fn whole(width: usize, height: usize) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }
}

/// The region moves in steps of this share of the frame's longest side, so it
/// holds still while the person sways. Each move nudges the mask a little.
const STEP_SHARE: usize = 30;
/// Frames between two looks at the whole frame, for someone joining in.
const SURVEY_EVERY: u32 = 30;
/// A mask value from here on counts as person.
const PERSON: u8 = 128;
/// A person covers at least this share of the mask (1/300).
const LEAST_SHARE: usize = 300;

/// Follows the person from mask to mask.
///
/// For each frame: when [`Focus::wants_survey`] says so, segment the whole
/// frame and pass that mask to [`Focus::survey`]. Then segment
/// [`Focus::region`] and pass that mask to [`Focus::follow`].
#[derive(Default)]
pub struct Focus {
    frame: (usize, usize),
    region: Option<Region>,
    since_survey: u32,
}

impl Focus {
    /// The part of a `width` × `height` frame to segment now.
    pub fn region(&mut self, width: usize, height: usize) -> Region {
        if self.frame != (width, height) {
            *self = Self {
                frame: (width, height),
                ..Self::default()
            };
        }
        self.region.unwrap_or(Region::whole(width, height))
    }

    /// Whether a look at the whole frame is due before the next frame.
    pub fn wants_survey(&self) -> bool {
        self.region.is_some() && self.since_survey >= SURVEY_EVERY
    }

    /// Widens the region to anyone in a mask of the whole frame.
    pub fn survey(&mut self, mask: &[u8], mask_width: usize) {
        self.since_survey = 0;
        let (width, height) = self.frame;
        let Some(region) = self.region else { return };
        if let Some(found) = self.around(mask, mask_width, Region::whole(width, height)) {
            let (x, y) = (region.x.min(found.x), region.y.min(found.y));
            self.region = Some(Region {
                x,
                y,
                width: (region.x + region.width).max(found.x + found.width) - x,
                height: (region.y + region.height).max(found.y + found.height) - y,
            });
        }
    }

    /// Takes in the mask of the last [`Focus::region`].
    pub fn follow(&mut self, mask: &[u8], mask_width: usize) {
        self.since_survey += 1;
        let (width, height) = self.frame;
        let seen = self.region.unwrap_or(Region::whole(width, height));
        let found = self.around(mask, mask_width, seen);
        let step = self.step();
        let moved = |a: usize, b: usize| a.abs_diff(b) > step;
        match (self.region, found) {
            // Inside the region and close to it: stay.
            (Some(region), Some(found))
                if !moved(region.x, found.x)
                    && !moved(region.y, found.y)
                    && !moved(region.x + region.width, found.x + found.width)
                    && !moved(region.y + region.height, found.y + found.height) => {}
            _ => self.region = found,
        }
    }

    fn step(&self) -> usize {
        (self.frame.0.max(self.frame.1) / STEP_SHARE).max(1)
    }

    /// The part of the frame around the person in a mask of `seen`, with room
    /// to move, on the step grid.
    fn around(&self, mask: &[u8], mask_width: usize, seen: Region) -> Option<Region> {
        let mask_height = mask.len().checked_div(mask_width)?;
        let (mut left, mut right, mut top, mut bottom, mut count) =
            (mask_width, 0, mask_height, 0, 0usize);
        for (y, row) in mask.chunks_exact(mask_width).enumerate() {
            for (x, value) in row.iter().enumerate() {
                if *value >= PERSON {
                    left = left.min(x);
                    right = right.max(x + 1);
                    top = top.min(y);
                    bottom = bottom.max(y + 1);
                    count += 1;
                }
            }
        }
        if count * LEAST_SHARE < mask.len() || count == 0 {
            return None;
        }
        let (width, height) = self.frame;
        let step = self.step();
        let span =
            |from: usize, to: usize, of: usize, start: usize, length: usize, limit: usize| {
                let (from, to) = (
                    start + from * length / of,
                    start + (to * length).div_ceil(of),
                );
                let margin = (to - from) / 6 + limit / 50;
                let from = from.saturating_sub(margin) / step * step;
                let to = (to + margin).div_ceil(step) * step;
                (from, to.min(limit) - from)
            };
        let (x, region_width) = span(left, right, mask_width, seen.x, seen.width, width);
        let (y, region_height) = span(top, bottom, mask_height, seen.y, seen.height, height);
        Some(Region {
            x,
            y,
            width: region_width,
            height: region_height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 64 × 64 mask of `seen` with people at the given frame rectangles.
    fn mask(seen: Region, people: &[Region]) -> Vec<u8> {
        (0..64 * 64)
            .map(|i| {
                let x = seen.x + (i % 64) * seen.width / 64;
                let y = seen.y + (i / 64) * seen.height / 64;
                let hit = people.iter().any(|p| {
                    (p.x..p.x + p.width).contains(&x) && (p.y..p.y + p.height).contains(&y)
                });
                if hit {
                    255
                } else {
                    0
                }
            })
            .collect()
    }

    fn holds(outer: Region, inner: Region) -> bool {
        outer.x <= inner.x
            && outer.y <= inner.y
            && outer.x + outer.width >= inner.x + inner.width
            && outer.y + outer.height >= inner.y + inner.height
    }

    #[test]
    fn it_closes_in_on_the_person_and_follows_them() {
        let mut focus = Focus::default();
        let mut person = Region {
            x: 300,
            y: 200,
            width: 200,
            height: 340,
        };
        let first = focus.region(960, 540);
        assert_eq!(first, Region::whole(960, 540));
        focus.follow(&mask(first, &[person]), 64);
        for _ in 0..40 {
            let region = focus.region(960, 540);
            assert!(holds(region, person), "{region:?} misses {person:?}");
            assert!(region.width < 480);
            person.x += 8;
            focus.follow(&mask(region, &[person]), 64);
        }
    }

    #[test]
    fn it_holds_still_for_small_movements() {
        let mut focus = Focus::default();
        let person = Region {
            x: 300,
            y: 200,
            width: 200,
            height: 340,
        };
        let whole = focus.region(960, 540);
        focus.follow(&mask(whole, &[person]), 64);
        let region = focus.region(960, 540);
        for shift in [6, 0, 9, 3] {
            let swayed = Region {
                x: person.x + shift,
                ..person
            };
            focus.follow(&mask(region, &[swayed]), 64);
            assert_eq!(focus.region(960, 540), region);
        }
    }

    #[test]
    fn someone_joining_in_is_noticed_and_an_empty_frame_starts_over() {
        let mut focus = Focus::default();
        let person = Region {
            x: 100,
            y: 200,
            width: 200,
            height: 340,
        };
        let guest = Region {
            x: 700,
            y: 220,
            width: 180,
            height: 320,
        };
        let whole = focus.region(960, 540);
        focus.follow(&mask(whole, &[person]), 64);
        let mut frames = 0;
        while !focus.wants_survey() {
            let region = focus.region(960, 540);
            focus.follow(&mask(region, &[person, guest]), 64);
            frames += 1;
            assert!(frames < 60);
        }
        focus.survey(&mask(whole, &[person, guest]), 64);
        for _ in 0..5 {
            let region = focus.region(960, 540);
            assert!(holds(region, person) && holds(region, guest), "{region:?}");
            focus.follow(&mask(region, &[person, guest]), 64);
        }
        let region = focus.region(960, 540);
        focus.follow(&mask(region, &[]), 64);
        assert_eq!(focus.region(960, 540), whole);
    }

    #[test]
    fn a_new_frame_size_starts_over() {
        let mut focus = Focus::default();
        let whole = focus.region(960, 540);
        focus.follow(
            &mask(
                whole,
                &[Region {
                    x: 0,
                    y: 0,
                    width: 300,
                    height: 300,
                }],
            ),
            64,
        );
        assert_eq!(focus.region(540, 960), Region::whole(540, 960));
    }
}
