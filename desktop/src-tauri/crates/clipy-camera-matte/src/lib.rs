//! Puts the person in a camera frame over a new background.
//!
//! A segmentation model says roughly where the person is: its mask is small,
//! soft at the edge, and wobbles from one frame to the next. Blending with
//! that mask directly gives a halo of the old room, a blurred outline and an
//! edge that flickers. [`Matte`] turns the mask into a clean cut-out:
//!
//! 1. **Tidy and steady.** Half-sure patches away from the person go. What is
//!    left follows a pixel closely where the picture changed and only slowly
//!    where it did not, so a still outline stays still and a moving one does
//!    not trail.
//! 2. **Sharp.** A guided filter (He and Sun) moves the edge onto the edge in
//!    the picture, at full frame size.
//! 3. **Remembers the room.** The camera rarely moves, so what was seen
//!    beside the person is what is behind their outline now. Matching pixels
//!    are room, whatever the model says.
//! 4. **Reads a real green or blue screen.** With one behind the person, the
//!    edge comes from the screen's colour, which keeps single hairs.
//! 5. **No colour left over.** A half-covered edge pixel holds some of the old
//!    room. That share is taken out before the new background goes in, and a
//!    blurred background is blurred without the person in it.
//!
//! Small models need all of it. Apple Vision's masks are steadier and closer to
//! the edge, so [`Model::Fine`] does less to them.
//!
//! No model and no platform code: macOS passes Apple Vision's mask and Windows
//! the MediaPipe model's. The Windows camera bubble runs this same crate as
//! WebAssembly (`src/lib/cameraMatte.ts`): after a change here, run
//! `node scripts/build-camera-matte.mjs` in `desktop/`.

mod focus;
mod keyer;
mod planes;
mod tidy;

pub use focus::{Focus, Region};

use keyer::ScreenKeyer;
use planes::{
    box_blur, dilate, grow, linear_steps, means_where, place, scale, smoothstep, Pixel, Plane, Quad,
};
use std::time::Duration;

/// Longest side of the planes the mask is refined on. The edge itself is
/// placed at the frame's own size.
const WORK_SIZE: usize = 320;
/// A longer gap than this starts afresh, so an old pose never shows through.
const RESET_AFTER: Duration = Duration::from_millis(250);

/// How the clean-up treats a model's masks.
struct Tuning {
    // How far the steadied mask moves toward a new one, per frame at 30 fps:
    // in a still picture, where it moved, and where the model changed its mind
    // by more than `JUMP`.
    follow_still: f32,
    follow_moving: f32,
    follow_jump: f32,
    /// Whether the mask is first moved onto edges in the picture's brightness.
    guide_first: bool,
    /// Whether pixels that look like the remembered room are taken out.
    match_room: bool,
    /// The mask values that become 0 and 1.
    edge: (f32, f32),
    /// How much of the edge is the filter's, which finds single hairs but also
    /// takes a dark book for hair. The rest is the mask as it is.
    filter_share: f32,
    /// The values at frame size that become 0 and 1.
    last: (f32, f32),
}

/// Small models: a soft, wobbling mask that draws the person a little large.
const ROUGH: Tuning = Tuning {
    follow_still: 0.15,
    follow_moving: 0.9,
    follow_jump: 0.6,
    guide_first: true,
    match_room: true,
    edge: (0.35, 0.8),
    filter_share: 1.0,
    last: (0.08, 0.92),
};
/// Apple Vision: already steady and close to the edge, so most of what the
/// rough masks need would only blur it and make it lag. Tuned on Vision's own
/// masks; with the values above, rooms came out no better than unfiltered.
const FINE: Tuning = Tuning {
    follow_still: 0.5,
    follow_moving: 1.0,
    follow_jump: 0.8,
    guide_first: false,
    match_room: false,
    edge: (0.0, 1.0),
    filter_share: 0.4,
    last: (0.05, 0.95),
};

/// A colour change up to this is camera noise.
const NOISE: f32 = 0.05;
/// How fast following speeds up with the change beyond the noise.
const MOTION_GAIN: f32 = 10.0;
/// The model changing its mind this much is followed even in a still picture.
const JUMP: f32 = 0.35;

// Guided filter smoothing: smaller follows the picture's edges more tightly.
const GUIDE_EPS: f32 = 1e-3;

/// The filter's window as a share of the planes' longest side.
const GUIDE_SHARE: usize = 180;

/// Alpha below this is background, above `PERSON` is person.
pub(crate) const ROOM: f32 = 0.06;
pub(crate) const PERSON: f32 = 0.94;
/// How far from the person a pixel must be before it is learnt as room.
const ROOM_MARGIN: usize = 3;
/// Only this close to the outline may the room memory overrule the model.
const EDGE_BAND: usize = 6;
const ROOM_FRAMES: f32 = 2.0;
const ROOM_LEARN: f32 = 0.12;
/// Colour distance at which a pixel stops matching the remembered room.
const ROOM_MATCH: f32 = 0.06;
/// The remembered room is dropped when most of it is this far off: the camera
/// moved or the light changed.
const ROOM_MOVED: f32 = 0.06;

const ALL_ROOM: u8 = 1;
const ALL_PERSON: u8 = 2;

/// Order of the colour bytes in a frame. The fourth byte is alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Rgba,
    Bgra,
}

/// The kind of masks a [`Matte`] gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Model {
    /// A small model's, such as MediaPipe's selfie segmenter.
    #[default]
    Rough,
    /// Apple Vision's.
    Fine,
}

impl Model {
    fn tuning(self) -> &'static Tuning {
        match self {
            Self::Rough => &ROUGH,
            Self::Fine => &FINE,
        }
    }
}

/// The model's mask: 0 for background to 255 for person, any size.
#[derive(Clone, Copy)]
pub struct Mask<'a> {
    pub data: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    /// The part of the frame the mask covers. Outside it is background.
    pub region: Region,
}

/// What goes behind the person.
#[derive(Clone, Copy)]
pub enum Backdrop<'a> {
    /// The room itself, blurred. The strength is the Gaussian's sigma as a
    /// share of the frame's longest side.
    Blur(f32),
    /// Tightly packed pixels of the frame's size, in the frame's byte order.
    Image(&'a [u8]),
    /// Nothing: the background comes out transparent, colours premultiplied.
    Clear,
}

/// Cleans up masks and composites frames of one camera. Keep one per stream:
/// it remembers the frames before.
#[derive(Default)]
pub struct Matte {
    model: Model,
    frame_size: (usize, usize),
    /// Size of the working planes.
    size: (usize, usize),
    last: Option<Duration>,
    /// The steadied mask.
    steady: Vec<f32>,
    colour: [Vec<f32>; 3],
    previous: [Vec<f32>; 3],
    luma: Vec<f32>,
    alpha: Vec<f32>,
    /// The empty room, and for how many frames each pixel of it was seen.
    room: [Vec<f32>; 3],
    room_seen: Vec<f32>,
    keyer: ScreenKeyer,
    /// What places the edge at frame size. In a room, the guided filter's
    /// slope for r, g and b and its offset; with a screen, see [`ScreenKeyer::key`].
    edge: Vec<Quad>,
    /// The guided filters' lines before they are averaged.
    lines: Vec<Quad>,
    /// Working pixels with nothing but room (`ALL_ROOM`) or person
    /// (`ALL_PERSON`) around them, where no edge has to be worked out.
    plain: Vec<u8>,
    scratch: Vec<f32>,
    near: Vec<f32>,
    columns: Vec<(usize, usize, f32)>,
}

impl Matte {
    pub fn new(model: Model) -> Self {
        Self {
            model,
            ..Self::default()
        }
    }

    fn tuning(&self) -> &'static Tuning {
        self.model.tuning()
    }

    /// Replaces the background of `frame` (`width` × `height`, `stride` bytes
    /// a row) in place. `at` is the frame's time on any steady clock.
    ///
    /// Returns `false`, leaving the frame untouched, when a buffer is smaller
    /// than its size says.
    #[allow(clippy::too_many_arguments)]
    pub fn composite(
        &mut self,
        frame: &mut [u8],
        width: usize,
        height: usize,
        stride: usize,
        order: Order,
        mask: Mask<'_>,
        backdrop: Backdrop<'_>,
        at: Duration,
    ) -> bool {
        let holds = |len: usize, stride: usize, row: usize, rows: usize| {
            row > 0 && rows > 0 && stride >= row && len >= stride * (rows - 1) + row
        };
        if width < 16
            || height < 16
            || !holds(frame.len(), stride, width * 4, height)
            || !holds(mask.data.len(), mask.stride, mask.width, mask.height)
            || !(1..=width).contains(&mask.region.width)
            || !(1..=height).contains(&mask.region.height)
            || mask.region.x > width - mask.region.width
            || mask.region.y > height - mask.region.height
            || matches!(backdrop, Backdrop::Image(pixels) if pixels.len() < width * height * 4)
        {
            return false;
        }
        self.resize(width, height);
        let step = match self.last {
            Some(last) if at >= last && at - last <= RESET_AFTER => {
                (at - last).as_secs_f32() * 30.0
            }
            Some(_) => {
                self.forget();
                0.0
            }
            None => 0.0,
        };
        self.last = Some(at);
        self.read_frame(frame, stride, order);
        self.steady_mask(mask, step);
        self.refine();
        let edge = EdgeColours::new(self, backdrop);
        self.draw(frame, stride, backdrop, order, &edge);
        true
    }

    /// Whether the last frame had a real green or blue screen behind the person.
    pub fn screen_found(&self) -> bool {
        self.keyer.active()
    }

    fn forget(&mut self) {
        self.last = None;
        self.room_seen.fill(0.0);
        self.keyer.forget();
    }

    fn resize(&mut self, width: usize, height: usize) {
        if self.frame_size == (width, height) {
            return;
        }
        self.frame_size = (width, height);
        let longest = width.max(height);
        // Half the frame at most: finer planes hold nothing the mask knows.
        let target = WORK_SIZE.min(longest / 2).max(8);
        let scaled = |side: usize| ((side * target + longest / 2) / longest).max(8);
        self.size = (scaled(width), scaled(height));
        let pixels = self.size.0 * self.size.1;
        for plane in self
            .colour
            .iter_mut()
            .chain(&mut self.previous)
            .chain(&mut self.room)
            .chain([
                &mut self.steady,
                &mut self.luma,
                &mut self.alpha,
                &mut self.room_seen,
            ])
        {
            plane.clear();
            plane.resize(pixels, 0.0);
        }
        for plane in [&mut self.edge, &mut self.lines] {
            plane.clear();
            plane.resize(pixels, Quad::ZERO);
        }
        self.columns = linear_steps(self.size.0, width);
        self.forget();
    }

    /// Averages the frame down to the working planes.
    fn read_frame(&mut self, frame: &[u8], stride: usize, order: Order) {
        std::mem::swap(&mut self.colour, &mut self.previous);
        let ((width, height), (w, h)) = (self.frame_size, self.size);
        let (red, blue) = match order {
            Order::Rgba => (0, 2),
            Order::Bgra => (2, 0),
        };
        let bounds: Vec<usize> = (0..=w).map(|x| x * width / w).collect();
        // Every second row and column is plenty once four or more make a pixel.
        let skip = if width / w >= 4 { 2 } else { 1 };
        let mut sums = vec![[0u32; 4]; w];
        for y in 0..h {
            sums.fill([0; 4]);
            for row in (y * height / h..(y + 1) * height / h).step_by(skip) {
                let row = &frame[row * stride..row * stride + width * 4];
                for (sum, span) in sums.iter_mut().zip(bounds.windows(2)) {
                    for pixel in row[span[0] * 4..span[1] * 4]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .step_by(skip)
                    {
                        sum[0] += u32::from(pixel[red]);
                        sum[1] += u32::from(pixel[1]);
                        sum[2] += u32::from(pixel[blue]);
                        sum[3] += 1;
                    }
                }
            }
            for (x, sum) in sums.iter().enumerate() {
                let i = y * w + x;
                let share = 1.0 / (sum[3].max(1) as f32 * 255.0);
                let [r, g, b] = [0, 1, 2].map(|c| sum[c] as f32 * share);
                self.colour[0][i] = r;
                self.colour[1][i] = g;
                self.colour[2][i] = b;
                self.luma[i] = 0.299 * r + 0.587 * g + 0.114 * b;
            }
        }
    }

    /// Step 1: the mask, steadied over time.
    fn steady_mask(&mut self, mask: Mask<'_>, step: f32) {
        let (w, h) = self.size;
        let mut plane = Plane::new(mask.width, mask.height);
        for (row, target) in mask
            .data
            .chunks(mask.stride)
            .zip(plane.data.chunks_exact_mut(mask.width))
        {
            for (value, byte) in target.iter_mut().zip(row) {
                *value = f32::from(*byte) / 255.0;
            }
        }
        let mut fresh = place(plane, mask.region, self.frame_size, w, h);
        tidy::tidy(&mut fresh, w, h);
        if step <= 0.0 {
            self.steady = fresh;
            return;
        }
        let [r, g, b] = &self.colour;
        let [pr, pg, pb] = &self.previous;
        let mut change: Vec<f32> = (0..w * h)
            .map(|i| {
                (r[i] - pr[i])
                    .abs()
                    .max((g[i] - pg[i]).abs())
                    .max((b[i] - pb[i]).abs())
            })
            .collect();
        box_blur(&mut change, &mut self.scratch, w, h, 2);
        let tuning = self.tuning();
        // The same steadiness in seconds, whatever the camera's frame rate.
        let still = 1.0 - (1.0 - tuning.follow_still).powf(step);
        for ((steady, fresh), change) in self.steady.iter_mut().zip(fresh).zip(change) {
            let mut follow = (still + (change - NOISE) * MOTION_GAIN)
                .clamp(still, tuning.follow_moving.max(still));
            let gap = fresh - *steady;
            if gap.abs() > JUMP {
                follow = follow.max(tuning.follow_jump);
            }
            *steady += follow * gap;
        }
    }

    /// Steps 2 to 4: the edge on the working planes, left as guided filter
    /// coefficients that [`Matte::draw`] applies to the full frame.
    fn refine(&mut self) {
        let (w, h) = self.size;
        let tuning = self.tuning();
        self.alpha.clear();
        self.alpha.extend_from_slice(&self.steady);
        if tuning.guide_first {
            self.guide_by_luma();
        }
        for alpha in &mut self.alpha {
            *alpha = smoothstep(*alpha, tuning.edge.0, tuning.edge.1);
        }

        // Pixels well away from the person, and pixels well inside.
        let away = |alpha: &[f32], distance: usize, is_other: &dyn Fn(f32) -> bool| {
            let other: Vec<bool> = alpha.iter().map(|alpha| is_other(*alpha)).collect();
            let mut near = grow(&other, w, h, distance);
            near.iter_mut().for_each(|near| *near = !*near);
            near
        };
        let is_room = away(&self.alpha, ROOM_MARGIN, &|alpha| alpha >= ROOM);
        let is_core = away(&self.alpha, EDGE_BAND, &|alpha| alpha <= PERSON);

        if tuning.match_room {
            self.check_room(&is_room);
        }
        if self.keyer.look(&self.colour, &is_room) {
            self.keyer.key(
                &self.colour,
                &is_room,
                &is_core,
                &mut self.alpha,
                &mut self.edge,
                w,
                h,
            );
        } else if tuning.match_room {
            self.match_room(&is_core);
        }
        if tuning.match_room {
            self.learn_room(&is_room);
        }

        // The filter spreads the edge by twice its radius, plus one pixel for
        // the scaling up.
        let spread = 2 * self.guide_radius() + 1;
        let all_room = away(&self.alpha, spread, &|alpha| alpha >= 0.02);
        let all_person = away(&self.alpha, spread, &|alpha| alpha <= 0.98);
        self.plain.clear();
        self.plain.extend(
            all_room
                .iter()
                .zip(&all_person)
                .map(|(room, person)| u8::from(*room) * ALL_ROOM + u8::from(*person) * ALL_PERSON),
        );
        if !self.keyer.active() {
            self.guide_by_colour();
        }
    }

    fn guide_radius(&self) -> usize {
        ((self.size.0.max(self.size.1) + GUIDE_SHARE / 2) / GUIDE_SHARE).max(1)
    }

    /// Fast guided filter of the alpha against the picture's brightness, where
    /// the alpha changes at all.
    fn guide_by_luma(&mut self) {
        let (w, h) = self.size;
        let radius = self.guide_radius();
        let mut lowest: Vec<f32> = self.alpha.iter().map(|alpha| -alpha).collect();
        dilate(
            &self.alpha,
            &mut self.near,
            &mut self.scratch,
            w,
            h,
            2 * radius,
        );
        let highest = std::mem::take(&mut self.near);
        let inverse = std::mem::take(&mut lowest);
        dilate(&inverse, &mut lowest, &mut self.scratch, w, h, 2 * radius);
        let edge: Vec<bool> = highest
            .iter()
            .zip(&lowest)
            .map(|(high, low)| high + low > 0.02)
            .collect();
        self.near = highest;

        let (alpha, luma) = (&self.alpha, &self.luma);
        let lines = &mut self.lines;
        means_where(
            &grow(&edge, w, h, radius),
            w,
            h,
            radius,
            |i| [luma[i], alpha[i], luma[i] * luma[i], luma[i] * alpha[i]],
            |i, [luma, alpha, square, product]| {
                // The line that maps brightness to alpha here.
                let slope =
                    (product - luma * alpha) / ((square - luma * luma).max(0.0) + GUIDE_EPS);
                lines[i] = [slope, alpha - slope * luma, 0.0, 0.0];
            },
        );
        let lines = &self.lines;
        let alpha = &mut self.alpha;
        means_where(
            &edge,
            w,
            h,
            radius,
            |i| [lines[i][0], lines[i][1]],
            |i, [slope, offset]| alpha[i] = slope * luma[i] + offset,
        );
    }

    /// Fast guided filter of the alpha against the picture's colours, left as
    /// coefficients for the full frame, wherever [`Matte::plain`] leaves an
    /// edge to work out. Colour finds the edge where skin and wall are equally
    /// bright.
    fn guide_by_colour(&mut self) {
        let (w, h) = self.size;
        let radius = self.guide_radius();
        // Scaling up also reads the pixels next to those.
        let open: Vec<bool> = self.plain.iter().map(|plain| *plain == 0).collect();
        let edge = grow(&open, w, h, 1);
        let [red, green, blue] = &self.colour;
        let alpha = &self.alpha;
        let lines = &mut self.lines;
        means_where(
            &grow(&edge, w, h, radius),
            w,
            h,
            radius,
            |i| {
                let (r, g, b, a) = (red[i], green[i], blue[i], alpha[i]);
                [
                    r,
                    g,
                    b,
                    a,
                    r * r,
                    r * g,
                    r * b,
                    g * g,
                    g * b,
                    b * b,
                    r * a,
                    g * a,
                    b * a,
                ]
            },
            |i, [r, g, b, a, rr, rg, rb, gg, gb, bb, ra, ga, ba]| {
                let rr = rr - r * r + GUIDE_EPS;
                let rg = rg - r * g;
                let rb = rb - r * b;
                let gg = gg - g * g + GUIDE_EPS;
                let gb = gb - g * b;
                let bb = bb - b * b + GUIDE_EPS;
                let to = [ra - r * a, ga - g * a, ba - b * a];
                // The symmetric 3 × 3 system, by cofactors.
                let c00 = gg * bb - gb * gb;
                let c01 = gb * rb - rg * bb;
                let c02 = rg * gb - gg * rb;
                let c11 = rr * bb - rb * rb;
                let c12 = rg * rb - rr * gb;
                let c22 = rr * gg - rg * rg;
                let scale = 1.0 / (rr * c00 + rg * c01 + rb * c02).max(1e-12);
                let slope = [
                    (c00 * to[0] + c01 * to[1] + c02 * to[2]) * scale,
                    (c01 * to[0] + c11 * to[1] + c12 * to[2]) * scale,
                    (c02 * to[0] + c12 * to[1] + c22 * to[2]) * scale,
                ];
                let offset = a - slope[0] * r - slope[1] * g - slope[2] * b;
                lines[i] = [slope[0], slope[1], slope[2], offset];
            },
        );
        let lines = &self.lines;
        let out = &mut self.edge;
        let share = self.model.tuning().filter_share;
        means_where(
            &edge,
            w,
            h,
            radius,
            |i| lines[i],
            |i, line| {
                out[i] = line.times(share);
                out[i][3] += alpha[i] * (1.0 - share);
            },
        );
    }

    /// Follows the camera's own brightness changes, and forgets a room that no
    /// longer matches.
    fn check_room(&mut self, is_room: &[bool]) {
        let seen: Vec<usize> = (0..is_room.len())
            .filter(|&i| is_room[i] && self.room_seen[i] >= ROOM_FRAMES)
            .collect();
        if seen.len() < is_room.len() / 200 + 16 {
            return;
        }
        for (room, colour) in self.room.iter_mut().zip(&self.colour) {
            let (was, now) = seen.iter().fold((0.0f32, 0.0f32), |(was, now), &i| {
                (was + room[i], now + colour[i])
            });
            let gain = ((now + 1.0) / (was + 1.0)).clamp(0.8, 1.25);
            room.iter_mut().for_each(|value| *value *= gain);
        }
        let moved = seen
            .iter()
            .filter(|&&i| self.room_distance(i) > ROOM_MOVED)
            .count();
        if moved * 2 > seen.len() {
            self.room_seen.fill(0.0);
        }
    }

    fn room_distance(&self, i: usize) -> f32 {
        (0..3).fold(0.0, |most, c| {
            most.max((self.colour[c][i] - self.room[c][i]).abs())
        })
    }

    /// Step 3: pixels at the outline that look like the remembered room go.
    fn match_room(&mut self, is_core: &[bool]) {
        let (w, h) = self.size;
        let mut distance: Vec<f32> = (0..w * h).map(|i| self.room_distance(i)).collect();
        box_blur(&mut distance, &mut self.scratch, w, h, 1);
        for i in 0..w * h {
            if !is_core[i] && self.room_seen[i] >= ROOM_FRAMES {
                let off = distance[i] / ROOM_MATCH;
                self.alpha[i] *= 1.0 - (-off * off).exp();
            }
        }
    }

    fn learn_room(&mut self, is_room: &[bool]) {
        for (i, is_room) in is_room.iter().enumerate() {
            if *is_room {
                let seen = (self.room_seen[i] + 1.0).min(30.0);
                self.room_seen[i] = seen;
                let rate = ROOM_LEARN.max(1.0 / seen);
                for c in 0..3 {
                    self.room[c][i] += rate * (self.colour[c][i] - self.room[c][i]);
                }
            }
        }
    }

    /// Step 5: places the edge at frame size and puts the person over the
    /// new background.
    fn draw(
        &self,
        frame: &mut [u8],
        stride: usize,
        backdrop: Backdrop<'_>,
        order: Order,
        edge: &EdgeColours,
    ) {
        let (width, height) = self.frame_size;
        let rows: Vec<(usize, usize, f32)> = linear_steps(self.size.1, height);
        let threads = if width * height > 1_000_000 {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
        } else {
            1
        };
        let band = height.div_ceil(threads);
        std::thread::scope(|scope| {
            for (index, part) in frame.chunks_mut(band * stride).enumerate() {
                let rows = &rows[index * band..((index + 1) * band).min(height)];
                let mut work = move || {
                    let mut line = Line::new();
                    for (y, (pixels, row)) in part.chunks_mut(stride).zip(rows).enumerate() {
                        let y = index * band + y;
                        self.draw_row(
                            &mut pixels[..width * 4],
                            y,
                            *row,
                            backdrop,
                            order,
                            edge,
                            &mut line,
                        );
                    }
                };
                if threads == 1 {
                    work();
                } else {
                    scope.spawn(work);
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_row(
        &self,
        pixels: &mut [u8],
        y: usize,
        (top, bottom, down): (usize, usize, f32),
        backdrop: Backdrop<'_>,
        order: Order,
        edge: &EdgeColours,
        line: &mut Line,
    ) {
        let w = self.size.0;
        let rows = |plane: usize| plane * w..(plane + 1) * w;
        line.edge.clear();
        line.edge.extend(
            self.edge[rows(top)]
                .iter()
                .zip(&self.edge[rows(bottom)])
                .map(|(a, b)| a.plus(b.minus(*a).times(down))),
        );
        line.plain.clear();
        line.plain.extend(
            self.plain[rows(top)]
                .iter()
                .zip(&self.plain[rows(bottom)])
                .map(|(a, b)| a & b),
        );
        let (red, blue) = match order {
            Order::Rgba => (0, 2),
            Order::Bgra => (2, 0),
        };
        let screen = self.keyer.channel();
        let last = self.tuning().last;
        edge.row(y, line);
        let width = self.frame_size.0;
        let pixels = pixels.as_chunks_mut::<4>().0;

        // Most of a row is all room or all person, in a few long runs.
        let kind = |x: usize| {
            let (left, right, _) = self.columns[x];
            line.plain[left] & line.plain[right]
        };
        let mut open = Vec::new();
        let mut start = 0;
        while start < width {
            let plain = kind(start);
            // Pixels between the same two working columns are of one kind.
            let mut end = start;
            while end < width && kind(end) == plain {
                let left = self.columns[end].0;
                end += self.columns[end..]
                    .iter()
                    .take_while(|column| column.0 == left)
                    .count();
            }
            match (plain, backdrop) {
                (ALL_ROOM, Backdrop::Clear) => pixels[start..end].fill([0; 4]),
                (ALL_ROOM, Backdrop::Image(image)) => {
                    let image = &image[(y * width + start) * 4..(y * width + end) * 4];
                    for (pixel, image) in
                        pixels[start..end].iter_mut().zip(image.as_chunks::<4>().0)
                    {
                        *pixel = [image[0], image[1], image[2], 255];
                    }
                }
                (ALL_PERSON, _) if screen.is_none() => {
                    pixels[start..end]
                        .iter_mut()
                        .for_each(|pixel| pixel[3] = 255);
                }
                _ => open.push((start..end, plain)),
            }
            start = end;
        }

        for (x, plain) in open
            .into_iter()
            .flat_map(|(run, plain)| run.map(move |x| (x, plain)))
        {
            let pixel = &mut pixels[x];
            let alpha = match plain {
                ALL_ROOM => 0.0,
                ALL_PERSON => 1.0,
                _ => {
                    let (left, right, across) = self.columns[x];
                    let from = line.edge[left];
                    let edge = from.plus(line.edge[right].minus(from).times(across));
                    let colour =
                        [pixel[red], pixel[1], pixel[blue]].map(|value| f32::from(value) / 255.0);
                    match screen {
                        Some(channel) => keyer::cover_at(colour, channel, edge),
                        None => {
                            let value = edge[0] * colour[0]
                                + edge[1] * colour[1]
                                + edge[2] * colour[2]
                                + edge[3];
                            smoothstep(value, last.0, last.1)
                        }
                    }
                }
            };
            if alpha <= 0.004 {
                match backdrop {
                    Backdrop::Image(image) => {
                        pixel[..3].copy_from_slice(&image[(y * width + x) * 4..][..3])
                    }
                    Backdrop::Clear => pixel.fill(0),
                    Backdrop::Blur(_) => {
                        let [r, g, b] = edge.blurred(line, x).map(|value| (value + 0.5) as u8);
                        pixel[red] = r;
                        pixel[1] = g;
                        pixel[blue] = b;
                    }
                }
                if !matches!(backdrop, Backdrop::Clear) {
                    pixel[3] = 255;
                }
                continue;
            }
            if alpha >= 0.996 {
                if let Some(channel) = screen {
                    let near = edge.near_screen(line, x);
                    if near > 0.0 {
                        let mut colour = [pixel[red], pixel[1], pixel[blue]].map(f32::from);
                        keyer::remove_spill(&mut colour, channel, near);
                        pixel[red] = colour[0] as u8;
                        pixel[1] = colour[1] as u8;
                        pixel[blue] = colour[2] as u8;
                    }
                }
                pixel[3] = 255;
                continue;
            }
            let behind = match backdrop {
                Backdrop::Blur(_) => edge.blurred(line, x),
                Backdrop::Image(image) => {
                    let at = (y * width + x) * 4;
                    [image[at + red], image[at + 1], image[at + blue]].map(f32::from)
                }
                Backdrop::Clear => [0.0; 3],
            };
            let seen = [pixel[red], pixel[1], pixel[blue]].map(f32::from);
            let mut person = edge.person(line, x, seen, alpha);
            if let Some(channel) = screen {
                keyer::remove_spill(&mut person, channel, 1.0);
            }
            let mixed =
                [0, 1, 2].map(|c| (person[c] * alpha + behind[c] * (1.0 - alpha) + 0.5) as u8);
            pixel[red] = mixed[0];
            pixel[1] = mixed[1];
            pixel[blue] = mixed[2];
            pixel[3] = match backdrop {
                Backdrop::Clear => (alpha * 255.0 + 0.5) as u8,
                _ => 255,
            };
        }
    }
}

/// Reused rows of one drawing thread.
struct Line {
    /// The current rows of [`Matte::edge`] and [`Matte::plain`].
    edge: Vec<Quad>,
    plain: Vec<u8>,
    /// The current row of [`EdgeColours::planes`], one after another.
    colours: Vec<f32>,
}

impl Line {
    fn new() -> Self {
        Self {
            edge: Vec::new(),
            plain: Vec::new(),
            colours: Vec::new(),
        }
    }
}

/// The person's and the room's own colours around the outline, estimated from
/// the pixels that are clearly one or the other. Smooth, so a quarter of the
/// working size is enough.
struct EdgeColours {
    /// Person r, g, b; room r, g, b; blurred room r, g, b; screen nearness.
    planes: Vec<Vec<f32>>,
    width: usize,
    columns: Vec<(usize, usize, f32)>,
    rows: Vec<(usize, usize, f32)>,
}

const PERSON_PLANES: usize = 0;
const ROOM_PLANES: usize = 3;
const BLUR_PLANES: usize = 6;

impl EdgeColours {
    fn new(matte: &Matte, backdrop: Backdrop<'_>) -> Self {
        let (width, height) = matte.frame_size;
        let (pw, ph) = matte.size;
        let (w, h) = ((pw / 2).max(4), (ph / 2).max(4));
        let shrink = |data: &[f32]| {
            scale(
                &Plane {
                    data: data.to_vec(),
                    width: pw,
                    height: ph,
                },
                w,
                h,
            )
            .data
        };
        let alpha = shrink(&matte.alpha);
        let colour = [
            shrink(&matte.colour[0]),
            shrink(&matte.colour[1]),
            shrink(&matte.colour[2]),
        ];
        let mut scratch = Vec::new();
        // Colours averaged where `weight` is high, spread a little beyond.
        let mut spread =
            |weight: Vec<f32>, radius: usize, passes: usize, floor: f32| -> Vec<Vec<f32>> {
                let mut total = weight.clone();
                for _ in 0..passes {
                    box_blur(&mut total, &mut scratch, w, h, radius);
                }
                colour
                    .iter()
                    .map(|channel| {
                        let mut sum: Vec<f32> = channel
                            .iter()
                            .zip(&weight)
                            .map(|(c, k)| c * k * 255.0)
                            .collect();
                        for _ in 0..passes {
                            box_blur(&mut sum, &mut scratch, w, h, radius);
                        }
                        sum.iter()
                            .zip(&total)
                            .map(|(sum, total)| sum / (total + floor))
                            .collect()
                    })
                    .collect()
            };
        let radius = (w.max(h) / 40).max(1);
        let mut planes = spread(
            alpha.iter().map(|a| a * a + 1e-4).collect(),
            radius,
            2,
            1e-6,
        );
        planes.extend(spread(
            alpha.iter().map(|a| (1.0 - a) * (1.0 - a) + 1e-4).collect(),
            radius,
            2,
            1e-6,
        ));
        if let Backdrop::Blur(strength) = backdrop {
            // The person is left out of the blur, or their colours would glow
            // around them. Three box passes come close to a Gaussian.
            let sigma = strength * w.max(h) as f32;
            let radius = (((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0)
                .round()
                .max(1.0) as usize;
            let mut near = Vec::new();
            dilate(&alpha, &mut near, &mut Vec::new(), w, h, 1);
            planes.extend(spread(
                near.iter().map(|a| (1.0 - a).powi(2) + 1e-4).collect(),
                radius,
                3,
                1e-6,
            ));
        }
        if matte.keyer.active() {
            let mut near: Vec<f32> = alpha.iter().map(|a| 1.0 - a).collect();
            box_blur(&mut near, &mut scratch, w, h, radius);
            box_blur(&mut near, &mut scratch, w, h, radius);
            near.iter_mut()
                .for_each(|value| *value = (*value * 3.0).min(1.0));
            planes.push(near);
        }
        Self {
            planes,
            width: w,
            columns: linear_steps(w, width),
            rows: linear_steps(h, height),
        }
    }

    /// Loads row `y` of every plane into `line`.
    fn row(&self, y: usize, line: &mut Line) {
        let (top, bottom, down) = self.rows[y];
        line.colours.clear();
        for plane in &self.planes {
            let (top, bottom) = (
                &plane[top * self.width..][..self.width],
                &plane[bottom * self.width..][..self.width],
            );
            line.colours
                .extend(top.iter().zip(bottom).map(|(a, b)| a + (b - a) * down));
        }
    }

    fn at(&self, line: &Line, plane: usize, x: usize) -> f32 {
        let (left, right, across) = self.columns[x];
        let row = &line.colours[plane * self.width..][..self.width];
        row[left] + (row[right] - row[left]) * across
    }

    fn blurred(&self, line: &Line, x: usize) -> [f32; 3] {
        [0, 1, 2].map(|c| self.at(line, BLUR_PLANES + c, x))
    }

    /// The person's colour in a pixel they cover by `alpha` (Forte's blur
    /// fusion): the smooth estimate plus the detail the pixel shows.
    fn person(&self, line: &Line, x: usize, seen: [f32; 3], alpha: f32) -> [f32; 3] {
        [0, 1, 2].map(|c| {
            let person = self.at(line, PERSON_PLANES + c, x);
            let room = self.at(line, ROOM_PLANES + c, x);
            (person + alpha * (seen[c] - alpha * person - (1.0 - alpha) * room)).clamp(0.0, 255.0)
        })
    }

    fn near_screen(&self, line: &Line, x: usize) -> f32 {
        self.at(line, self.planes.len() - 1, x)
    }
}

#[cfg(test)]
mod tests;
