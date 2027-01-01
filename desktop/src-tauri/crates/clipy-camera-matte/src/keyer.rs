//! Finds a real green or blue screen behind the person and keys on its colour.

use crate::planes::{box_blur, dilate, Quad};

/// How much stronger than the other two the screen's channel must be.
const MIN_STRENGTH: f32 = 0.12;
/// Share of the background that has to be screen before keying starts. Set
/// high: a room with a green wall and a door is still a room.
const START_SHARE: f32 = 0.93;
const STOP_SHARE: f32 = 0.85;
/// Frames in a row before the keyer switches on or off.
const SETTLE: i32 = 8;
/// How far outside the model's outline hair may reach, on the working planes.
const REACH: usize = 14;
// Share of the screen's colour left in a pixel: below LOW it is all person.
const KEY_LOW: f32 = 0.18;
const KEY_HIGH: f32 = 0.85;

/// Keys on the screen's colour once one has been behind the person for a
/// moment.
#[derive(Default)]
pub(crate) struct ScreenKeyer {
    /// 1 for green, 2 for blue.
    channel: usize,
    active: bool,
    /// Whether a background was judged before. The first one decides at once,
    /// or a camera would start with a green rim.
    judged: bool,
    /// Counts up to `SETTLE` while the picture disagrees with `active`.
    votes: i32,
}

/// How much of the person covers a pixel (0..1 colour), from what
/// [`ScreenKeyer::key`] left for its place.
pub(crate) fn cover_at(
    colour: [f32; 3],
    channel: usize,
    [strength, inside, reach, _]: Quad,
) -> f32 {
    (cover(colour, channel, strength) * reach).max(inside)
}

fn cover(colour: [f32; 3], channel: usize, strength: f32) -> f32 {
    let left = lead(colour, channel) / strength;
    1.0 - ((left - KEY_LOW) / (KEY_HIGH - KEY_LOW)).clamp(0.0, 1.0)
}

/// The channel's lead over the stronger of the other two.
fn lead(colour: [f32; 3], channel: usize) -> f32 {
    let other = if channel == 1 { colour[2] } else { colour[1] };
    colour[channel] - colour[0].max(other)
}

/// Takes the screen's reflected light off a person pixel (0..255 colours).
///
/// The channel may reach halfway from the mean of the other two to the
/// stronger of them. Up to the stronger one, green light on skin stays as a
/// yellow rim; down to the mean, yellow clothes turn orange at the edge.
pub(crate) fn remove_spill(colour: &mut [f32; 3], channel: usize, amount: f32) {
    let (red, other) = (colour[0], colour[3 - channel]);
    let extra = colour[channel] - (red.max(other) + (red + other) * 0.5) * 0.5;
    if extra > 0.0 {
        colour[channel] -= extra * amount;
    }
}

impl ScreenKeyer {
    pub fn active(&self) -> bool {
        self.active
    }

    pub fn channel(&self) -> Option<usize> {
        self.active.then_some(self.channel)
    }

    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// Looks at the background for a screen; returns whether to key.
    pub fn look(&mut self, colour: &[Vec<f32>; 3], is_room: &[bool]) -> bool {
        let (mut room, mut screens) = (0u32, [0u32; 3]);
        for i in (0..is_room.len()).filter(|&i| is_room[i]) {
            room += 1;
            let pixel = [colour[0][i], colour[1][i], colour[2][i]];
            for channel in [1, 2] {
                screens[channel] += u32::from(lead(pixel, channel) > MIN_STRENGTH);
            }
        }
        // Too little background to judge: leave things as they are.
        if (room as usize) < is_room.len() / 20 {
            return self.active;
        }
        let best = if screens[2] > screens[1] { 2 } else { 1 };
        let share = |channel: usize| screens[channel] as f32 / room as f32;
        let disagrees = if self.active {
            share(self.channel) < STOP_SHARE
        } else {
            share(best) > START_SHARE
        };
        self.votes = if disagrees { self.votes + 1 } else { 0 };
        let first = !std::mem::replace(&mut self.judged, true);
        if self.votes >= SETTLE || (first && disagrees) {
            self.votes = 0;
            self.active = !self.active;
            self.channel = best;
        }
        self.active
    }

    /// Replaces the outline in `alpha` with one read from the screen's colour,
    /// and leaves in `edge` what does the same at frame size: the screen's
    /// strength, how surely a pixel is inside the person, and whether the
    /// outline may reach it. The inside of the person stays, whatever they
    /// wear, and so does everything far outside, such as the screen's stand.
    #[allow(clippy::too_many_arguments)]
    pub fn key(
        &self,
        colour: &[Vec<f32>; 3],
        is_room: &[bool],
        is_core: &[bool],
        alpha: &mut [f32],
        edge: &mut [Quad],
        w: usize,
        h: usize,
    ) {
        let mut reach = Vec::new();
        dilate(alpha, &mut reach, &mut Vec::new(), w, h, REACH);
        let pixel = |i: usize| [colour[0][i], colour[1][i], colour[2][i]];
        // The screen's own strength around each pixel, since light falls off.
        for (i, edge) in edge.iter_mut().enumerate() {
            let weight = if is_room[i] { 1.0 } else { 1e-3 };
            *edge = [
                lead(pixel(i), self.channel).max(0.0) * weight,
                weight,
                0.0,
                0.0,
            ];
        }
        let mut scratch = Vec::new();
        for _ in 0..2 {
            box_blur(edge, &mut scratch, w, h, (w.max(h) / 12).max(1));
        }
        let mut inside: Vec<f32> = is_core
            .iter()
            .map(|core| f32::from(u8::from(*core)))
            .collect();
        box_blur(&mut inside, &mut Vec::new(), w, h, 2);
        for (i, edge) in edge.iter_mut().enumerate() {
            let strength = (edge[0] / edge[1]).max(MIN_STRENGTH);
            *edge = [
                strength,
                inside[i],
                f32::from(u8::from(reach[i] >= 0.5)),
                0.0,
            ];
            alpha[i] = cover_at(pixel(i), self.channel, *edge);
        }
    }
}
