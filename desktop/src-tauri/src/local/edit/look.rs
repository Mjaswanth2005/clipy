//! What is drawn into the edited picture: the zoom on clicks and the
//! captions. Both are off unless somebody asks for them, and both run on the
//! edited video's clock, so a cut never makes them jump.

use anyhow::{bail, Result};
use cosmic_text::{Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use ffmpeg::{format, frame};
use serde_json::{json, Value};

use super::camera::{Camera, Click, View, WHOLE};
use super::captions::Cue;
use super::plan::Plan;

/// The captions' letters, as a part of the picture's height, and the most
/// that lets a line of a tall and narrow picture hold a few words.
const LETTERS: f32 = 0.045;
const LETTERS_WIDE: f32 = 0.041;
/// How much of the picture's width captions take at most.
const CAPTION_WIDTH: f32 = 0.86;
/// How dark the box behind the words is.
const BOX: f32 = 0.74;

pub(crate) struct Look {
    pub camera: Camera,
    pub cues: Vec<Cue>,
}

impl Look {
    pub(crate) fn changes_nothing(&self) -> bool {
        self.camera.is_still() && self.cues.is_empty()
    }

    /// The next time after `ms` at which the picture changes although nothing
    /// new is on screen. `frame_ms` is how often a moving one is drawn.
    pub(crate) fn next_change(&self, ms: f64, frame_ms: f64) -> Option<f64> {
        let moves = if self.camera.moves_at(ms) { Some(ms + frame_ms) } else { self.camera.next_start(ms) };
        let after = self.cues.partition_point(|cue| cue.end_ms <= ms);
        let cue = self.cues.get(after).map(|cue| if cue.start_ms > ms { cue.start_ms } else { cue.end_ms });
        moves.into_iter().chain(cue).min_by(f64::total_cmp)
    }

    fn cue_at(&self, ms: f64) -> Option<usize> {
        let index = self.cues.partition_point(|cue| cue.end_ms <= ms);
        self.cues.get(index).is_some_and(|cue| cue.start_ms <= ms).then_some(index)
    }
}

type Rect = [f64; 4];

fn rect(value: &Value) -> Option<Rect> {
    let read = |key: &str| value[key].as_f64().filter(|v| v.is_finite());
    let rect = [read("x")?, read("y")?, read("width")?, read("height")?];
    (rect[2] > 0.0 && rect[3] > 0.0).then_some(rect)
}

/// Which part of the desktop was recorded, and since when. A recorded window
/// can move.
struct Captured {
    first: Rect,
    later: Vec<(f64, Rect)>,
}

impl Captured {
    fn read(interactions: &Value) -> Option<Self> {
        let mut later: Vec<(f64, Rect)> = interactions["capture_timeline"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|sample| Some((sample["time_ms"].as_f64()?, rect(sample)?)))
            .collect();
        later.sort_by(|a, b| a.0.total_cmp(&b.0));
        let first = rect(&interactions["capture"]).or(later.first().map(|(_, rect)| *rect))?;
        Some(Self { first, later })
    }

    fn at(&self, ms: f64) -> Rect {
        let next = self.later.partition_point(|(from, _)| *from <= ms);
        next.checked_sub(1).map_or(self.first, |i| self.later[i].1)
    }
}

/// The clicks of the original that are in the edited video, on its clock.
pub(crate) fn clicks(interactions: &Value, plan: &Plan) -> Vec<Click> {
    let Some(captured) = Captured::read(interactions) else {
        return Vec::new();
    };
    interactions["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|event| event["kind"] == "down")
        .filter_map(|event| {
            let ms = event["time_ms"].as_f64().filter(|ms| ms.is_finite())?;
            let [x, y, width, height] = captured.at(ms);
            Some(Click { ms: plan.place(ms)?, x: (event["x"].as_f64()? - x) / width, y: (event["y"].as_f64()? - y) / height })
        })
        .filter(|click| (0.0..=1.0).contains(&click.x) && (0.0..=1.0).contains(&click.y))
        .collect()
}

/// Moves the pointer evidence of the edited video to where it is seen in the
/// zoomed picture, or a crop around a click would show something else. A
/// point the zoom leaves out ends up outside the capture rectangle, which
/// readers take as off screen.
pub(crate) fn follow_zoom(interactions: &mut Value, camera: &mut Camera) {
    if camera.is_still() {
        return;
    }
    let Some(captured) = Captured::read(interactions) else {
        return;
    };
    let output = |key: &str| interactions["capture"][key].as_f64().filter(|v| *v > 0.0);
    let (output_width, output_height) = (output("output_width"), output("output_height"));
    for event in interactions["events"].as_array_mut().into_iter().flatten() {
        let Some(ms) = event["time_ms"].as_f64().filter(|ms| ms.is_finite()) else {
            continue;
        };
        let view = camera.at(ms);
        if view == WHOLE {
            continue;
        }
        let [x, y, width, height] = captured.at(ms);
        let mut place = |key: &str, from: f64, length: f64, seen: f64| {
            if let Some(value) = event[key].as_f64() {
                event[key] = json!(from + ((value - from) / length - seen) / view.size * length);
            }
        };
        place("x", x, width, view.x);
        place("y", y, height, view.y);
        // These are pixels of the video already.
        if let Some(width) = output_width {
            place("render_x", 0.0, width, view.x);
        }
        if let Some(height) = output_height {
            place("render_y", 0.0, height, view.y);
        }
    }
}

/// Draws a `Look` into NV12 pictures of one size.
pub(crate) struct Painter {
    look: Look,
    writer: Option<Writer>,
    /// The caption that was drawn last.
    drawn: Option<(usize, Overlay)>,
}

impl Painter {
    pub(crate) fn new(look: Look) -> Result<Self> {
        let writer = if look.cues.is_empty() { None } else { Some(Writer::new()?) };
        Ok(Self { look, writer, drawn: None })
    }

    pub(crate) fn next_change(&self, ms: f64, frame_ms: f64) -> Option<f64> {
        self.look.next_change(ms, frame_ms)
    }

    pub(crate) fn paint(&mut self, picture: &frame::Video, ms: f64) -> frame::Video {
        let view = self.look.camera.at(ms);
        let mut out = if view == WHOLE { picture.clone() } else { zoomed(picture, view) };
        if let (Some(cue), Some(writer)) = (self.look.cue_at(ms), self.writer.as_mut()) {
            if self.drawn.as_ref().is_none_or(|(index, _)| *index != cue) {
                self.drawn = Some((cue, writer.write(&self.look.cues[cue].text, out.width(), out.height())));
            }
            if let Some((_, overlay)) = &self.drawn {
                overlay.lay_over(&mut out);
            }
        }
        out
    }
}

/// The part of the picture that `view` shows, at the size of the picture.
/// Places between pixels count, or a slow zoom would shake.
fn zoomed(picture: &frame::Video, view: View) -> frame::Video {
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let mut out = frame::Video::new(format::Pixel::NV12, picture.width(), picture.height());
    out.set_color_range(picture.color_range());
    out.set_color_space(picture.color_space());
    for (plane, w, h, channels) in [(0, width, height, 1), (1, width / 2, height / 2, 2)] {
        let (from, to) = (picture.stride(plane), out.stride(plane));
        enlarge(picture.data(plane), from, out.data_mut(plane), to, (w, h, channels), view);
    }
    out
}

/// For each place in the enlarged row: the first of four source pixels and
/// how much each of them counts (Catmull-Rom, which keeps letters sharp).
fn taps(length: usize, from: f64, size: f64) -> Vec<([usize; 4], [f32; 4])> {
    (0..length)
        .map(|i| {
            let at = from * length as f64 + (i as f64 + 0.5) * size - 0.5;
            let whole = at.floor();
            let t = (at - whole) as f32;
            let pixel = |offset: i64| (whole as i64 + offset).clamp(0, length as i64 - 1) as usize;
            let (t2, t3) = (t * t, t * t * t);
            (
                [pixel(-1), pixel(0), pixel(1), pixel(2)],
                [
                    0.5 * (-t3 + 2.0 * t2 - t),
                    0.5 * (3.0 * t3 - 5.0 * t2 + 2.0),
                    0.5 * (-3.0 * t3 + 4.0 * t2 + t),
                    0.5 * (t3 - t2),
                ],
            )
        })
        .collect()
}

fn enlarge(source: &[u8], source_stride: usize, out: &mut [u8], out_stride: usize, (width, height, channels): (usize, usize, usize), view: View) {
    let columns = taps(width, view.x, view.size);
    let rows = taps(height, view.y, view.size);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let each = height.div_ceil(threads).max(1);
    let row_bytes = width * channels;
    std::thread::scope(|scope| {
        for (part, out) in out.chunks_mut(each * out_stride).take(height.div_ceil(each)).enumerate() {
            let (columns, rows) = (&columns, &rows);
            scope.spawn(move || {
                // The last few source rows, made as wide as the output.
                let mut wide: [(usize, Vec<f32>); 4] = std::array::from_fn(|_| (usize::MAX, vec![0.0; row_bytes]));
                for (line, (from, share)) in out.chunks_mut(out_stride).zip(&rows[part * each..]) {
                    for row in from {
                        let slot = &mut wide[row % 4];
                        if slot.0 != *row {
                            slot.0 = *row;
                            let source = &source[row * source_stride..][..row_bytes];
                            for (pixel, (from, share)) in slot.1.chunks_exact_mut(channels).zip(columns) {
                                for (channel, value) in pixel.iter_mut().enumerate() {
                                    *value = (0..4).map(|i| f32::from(source[from[i] * channels + channel]) * share[i]).sum();
                                }
                            }
                        }
                    }
                    let [a, b, c, d] = from.map(|row| &wide[row % 4].1[..row_bytes]);
                    for (i, value) in line[..row_bytes].iter_mut().enumerate() {
                        *value = (a[i] * share[0] + b[i] * share[1] + c[i] * share[2] + d[i] * share[3] + 0.5) as u8;
                    }
                }
            });
        }
    });
}

/// How large captions are in a picture, for the preview too.
pub(crate) fn letter_size(width: u32, height: u32) -> f32 {
    (height as f32 * LETTERS).min(width as f32 * LETTERS_WIDE).max(8.0)
}

/// Writes captions with the computer's own fonts, so that every language it
/// can show works.
struct Writer {
    fonts: FontSystem,
    glyphs: SwashCache,
}

impl Writer {
    fn new() -> Result<Self> {
        let fonts = FontSystem::new();
        if fonts.db().is_empty() {
            bail!("This computer has no fonts to write captions with");
        }
        Ok(Self { fonts, glyphs: SwashCache::new() })
    }

    fn write(&mut self, text: &str, width: u32, height: u32) -> Overlay {
        let size = letter_size(width, height);
        let line = (size * 1.28).round();
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, line));
        buffer.set_size(Some(width as f32 * CAPTION_WIDTH), None);
        buffer.set_text(text, &Attrs::new().family(Family::SansSerif).weight(Weight::BOLD), Shaping::Advanced, Some(Align::Center));
        buffer.shape_until_scroll(&mut self.fonts, false);
        let (mut left, mut right, mut lines) = (f32::MAX, 0.0_f32, 0_usize);
        for run in buffer.layout_runs() {
            lines += 1;
            for glyph in run.glyphs {
                left = left.min(glyph.x);
                right = right.max(glyph.x + glyph.w);
            }
        }
        if right <= left {
            return Overlay::default();
        }
        let (pad_x, pad_y) = ((size * 0.55).round(), (size * 0.28).round());
        // Even, because colour has half the pixels.
        let even = |v: f32| (v.max(0.0) as usize).div_ceil(2) * 2;
        let box_width = even(right - left + 2.0 * pad_x).min(width as usize);
        let box_height = even(lines as f32 * line + 2.0 * pad_y).min(height as usize);
        let mut overlay = Overlay::new(box_width, box_height, size * 0.35);
        overlay.x = (width as usize - box_width) / 4 * 2;
        overlay.y = (height as usize).saturating_sub(box_height + even(height as f32 * 0.05)) / 2 * 2;
        buffer.draw(&mut self.fonts, &mut self.glyphs, Color::rgb(255, 255, 255), |x, y, w, h, color| {
            for (dx, dy) in (0..h as i32).flat_map(|dy| (0..w as i32).map(move |dx| (dx, dy))) {
                overlay.ink(x + dx + (pad_x - left) as i32, y + dy + pad_y as i32, color);
            }
        });
        overlay
    }
}

/// A caption as colour and cover, ready to be laid over a picture.
#[derive(Default)]
struct Overlay {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    /// Red, green, blue, all multiplied by the cover, which comes last.
    pixels: Vec<[f32; 4]>,
}

impl Overlay {
    fn new(width: usize, height: usize, radius: f32) -> Self {
        let edge = |at: usize, length: usize| {
            let at = at as f32 + 0.5;
            (radius - at).max(at - (length as f32 - radius)).max(0.0)
        };
        let pixels = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| [0.0, 0.0, 0.0, BOX * (radius - edge(x, width).hypot(edge(y, height)) + 0.5).clamp(0.0, 1.0)])
            .collect();
        Self { x: 0, y: 0, width, height, pixels }
    }

    fn ink(&mut self, x: i32, y: i32, color: Color) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else { return };
        if x >= self.width || y >= self.height {
            return;
        }
        let cover = f32::from(color.a()) / 255.0;
        let pixel = &mut self.pixels[y * self.width + x];
        for (value, ink) in pixel.iter_mut().zip([color.r(), color.g(), color.b(), 255]) {
            *value = *value * (1.0 - cover) + f32::from(ink) / 255.0 * cover;
        }
    }

    fn lay_over(&self, picture: &mut frame::Video) {
        if self.pixels.is_empty() {
            return;
        }
        let stride = picture.stride(0);
        let light = picture.data_mut(0);
        for (row, pixels) in self.pixels.chunks_exact(self.width).enumerate() {
            let line = &mut light[(self.y + row) * stride + self.x..][..self.width];
            for (value, [r, g, b, cover]) in line.iter_mut().zip(pixels) {
                let ink = 16.0 * cover + 219.0 * (0.2126 * r + 0.7152 * g + 0.0722 * b);
                *value = (f32::from(*value) * (1.0 - cover) + ink + 0.5) as u8;
            }
        }
        let stride = picture.stride(1);
        let colour = picture.data_mut(1);
        for row in 0..self.height / 2 {
            let line = &mut colour[(self.y / 2 + row) * stride + self.x..][..self.width];
            for (column, value) in line.chunks_exact_mut(2).enumerate() {
                let mut sum = [0.0_f32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let pixel = self.pixels[(row * 2 + dy) * self.width + column * 2 + dx];
                    sum.iter_mut().zip(pixel).for_each(|(sum, value)| *sum += value / 4.0);
                }
                let [r, g, b, cover] = sum;
                let light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                let ink = [(b - light) / 1.8556, (r - light) / 1.5748].map(|c| 128.0 * cover + 224.0 * c);
                for (value, ink) in value.iter_mut().zip(ink) {
                    *value = (f32::from(*value) * (1.0 - cover) + ink + 0.5) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::plan::Span;
    use super::*;

    /// Light grows to the right, blue downwards.
    fn slope(width: u32, height: u32) -> frame::Video {
        let mut picture = frame::Video::new(format::Pixel::NV12, width, height);
        let stride = picture.stride(0);
        for (y, row) in picture.data_mut(0).chunks_mut(stride).take(height as usize).enumerate() {
            let _ = y;
            row[..width as usize].iter_mut().enumerate().for_each(|(x, v)| *v = (x * 200 / width as usize) as u8 + 20);
        }
        let stride = picture.stride(1);
        for (y, row) in picture.data_mut(1).chunks_mut(stride).take(height as usize / 2).enumerate() {
            row[..width as usize].chunks_exact_mut(2).for_each(|v| {
                v[0] = (y * 400 / height as usize) as u8 + 20;
                v[1] = 128;
            });
        }
        picture
    }

    fn light(picture: &frame::Video, x: usize, y: usize) -> i32 {
        i32::from(picture.data(0)[y * picture.stride(0) + x])
    }

    #[test]
    fn the_zoom_shows_that_part_of_the_picture() {
        let picture = slope(640, 360);
        let out = zoomed(&picture, View { x: 0.25, y: 0.5, size: 0.5 });
        for (x, y) in [(0, 0), (320, 100), (639, 359)] {
            assert!((light(&out, x, y) - light(&picture, 160 + x / 2, 180)).abs() <= 1, "at {x}, {y}");
        }
        let blue = |p: &frame::Video, y: usize| i32::from(p.data(1)[y * p.stride(1) + 100]);
        assert!((blue(&out, 0) - blue(&picture, 90)).abs() <= 1 && (blue(&out, 179) - blue(&picture, 179)).abs() <= 1);
    }

    #[test]
    fn a_caption_is_light_words_on_a_dark_box_at_the_bottom() {
        let look = Look {
            camera: Camera::new(&[], 5_000.0),
            cues: vec![Cue { start_ms: 1_000.0, end_ms: 2_000.0, text: "Press the refund button".into() }],
        };
        assert_eq!(look.next_change(0.0, 33.0), Some(1_000.0));
        assert_eq!(look.next_change(1_000.0, 33.0), Some(2_000.0));
        assert_eq!(look.next_change(2_000.0, 33.0), None);
        let mut painter = Painter::new(look).unwrap();
        let mut picture = frame::Video::new(format::Pixel::NV12, 1280, 720);
        picture.data_mut(0).fill(120);
        picture.data_mut(1).fill(90);
        let same = painter.paint(&picture, 500.0);
        assert_eq!(same.data(0), picture.data(0));
        let with = painter.paint(&picture, 1_500.0);
        let box_of = |low: i32, high: i32| {
            let places: Vec<(usize, usize)> =
                (0..720).flat_map(|y| (0..1280).map(move |x| (x, y))).filter(|(x, y)| (low..=high).contains(&light(&with, *x, *y))).collect();
            let (xs, ys): (Vec<usize>, Vec<usize>) = places.iter().copied().unzip();
            (places.len(), xs.iter().min().copied(), xs.iter().max().copied(), ys.iter().min().copied(), ys.iter().max().copied())
        };
        let (words, left, right, top, bottom) = box_of(225, 236);
        assert!(words > 1_500, "{words}");
        let middle = (left.unwrap() + right.unwrap()) / 2;
        assert!((630..=650).contains(&middle), "{left:?} {right:?}");
        assert!(top.unwrap() > 600 && bottom.unwrap() < 690, "{top:?} {bottom:?}");
        assert!(box_of(0, 60).0 > 8_000);
        assert_eq!(light(&with, 5, 5), 120);
    }

    #[test]
    fn clicks_and_the_pointer_follow_the_window_the_cuts_and_the_zoom() {
        let mut interactions = json!({
            "capture": {"x": 100, "y": 0, "width": 1000, "height": 500, "output_width": 2000, "output_height": 1000},
            "capture_timeline": [{"time_ms": 6_000, "x": 300, "y": 0, "width": 1000, "height": 500}],
            "events": [
                {"kind": "down", "time_ms": 2_000, "x": 5, "y": 5},
                {"kind": "down", "time_ms": 3_000, "x": 200, "y": 50},
                {"kind": "down", "time_ms": 8_000, "x": 1050, "y": 375, "render_x": 1500, "render_y": 750},
            ],
        });
        let plan = Plan::new(&[Span { start_ms: 2_500, end_ms: 4_000 }], 20_000).unwrap();
        let found = clicks(&interactions, &plan);
        assert_eq!(found, [Click { ms: 6_500.0, x: 0.75, y: 0.75 }]);
        // The sidecar of the edited video is on its clock.
        interactions["events"][2]["time_ms"] = json!(6_500.0);
        let mut camera = Camera::new(&found, 18_500.0);
        let view = camera.at(6_500.0);
        assert!(view.size < 0.8);
        follow_zoom(&mut interactions, &mut camera);
        let event = &interactions["events"][2];
        let seen = (0.75 - view.x) / view.size;
        assert!((event["x"].as_f64().unwrap() - (300.0 + seen * 1000.0)).abs() < 0.01, "{event}");
        assert!((event["render_x"].as_f64().unwrap() - seen * 2000.0).abs() < 0.01, "{event}");
        assert_eq!(interactions["events"][0]["x"], 5);
    }
}
