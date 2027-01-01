//! Small image helpers on single-channel `f32` planes.

use crate::Region;

/// A single-channel image.
#[derive(Clone, Debug, Default)]
pub(crate) struct Plane {
    pub data: Vec<f32>,
    pub width: usize,
    pub height: usize,
}

impl Plane {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            data: vec![0.0; width * height],
            width,
            height,
        }
    }
}

/// A pixel the filters can average: one value, or four at once, which costs
/// little more than one.
pub(crate) trait Pixel: Copy {
    const ZERO: Self;
    fn plus(self, other: Self) -> Self;
    fn minus(self, other: Self) -> Self;
    fn times(self, factor: f32) -> Self;
}

impl Pixel for f32 {
    const ZERO: Self = 0.0;
    fn plus(self, other: Self) -> Self {
        self + other
    }
    fn minus(self, other: Self) -> Self {
        self - other
    }
    fn times(self, factor: f32) -> Self {
        self * factor
    }
}

/// Four values that are filtered together.
pub(crate) type Quad = [f32; 4];

impl Pixel for Quad {
    const ZERO: Self = [0.0; 4];
    fn plus(self, o: Self) -> Self {
        [
            self[0] + o[0],
            self[1] + o[1],
            self[2] + o[2],
            self[3] + o[3],
        ]
    }
    fn minus(self, o: Self) -> Self {
        [
            self[0] - o[0],
            self[1] - o[1],
            self[2] - o[2],
            self[3] - o[3],
        ]
    }
    fn times(self, f: f32) -> Self {
        [self[0] * f, self[1] * f, self[2] * f, self[3] * f]
    }
}

/// Mean over a (2r+1)² window, clamped at the borders. `values` is replaced.
pub(crate) fn box_blur<P: Pixel>(
    values: &mut [P],
    scratch: &mut Vec<P>,
    width: usize,
    height: usize,
    radius: usize,
) {
    if radius == 0 || values.is_empty() {
        return;
    }
    scratch.clear();
    scratch.resize(values.len(), P::ZERO);
    for (row, out) in values
        .chunks_exact(width)
        .zip(scratch.chunks_exact_mut(width))
    {
        let mut count = radius.min(width);
        let mut sum = row[..count]
            .iter()
            .fold(P::ZERO, |sum, value| sum.plus(*value));
        for x in 0..width {
            if x + radius < width {
                sum = sum.plus(row[x + radius]);
                count += 1;
            }
            out[x] = sum.times(1.0 / count as f32);
            if x >= radius {
                sum = sum.minus(row[x - radius]);
                count -= 1;
            }
        }
    }
    // Down the columns a row at a time, so the inner loops stay on one cache line.
    let mut sums = vec![P::ZERO; width];
    let mut count = radius.min(height);
    for row in scratch.chunks_exact(width).take(count) {
        for (sum, value) in sums.iter_mut().zip(row) {
            *sum = sum.plus(*value);
        }
    }
    for y in 0..height {
        if y + radius < height {
            for (sum, value) in sums.iter_mut().zip(&scratch[(y + radius) * width..]) {
                *sum = sum.plus(*value);
            }
            count += 1;
        }
        let scale = 1.0 / count as f32;
        for (out, sum) in values[y * width..(y + 1) * width].iter_mut().zip(&sums) {
            *out = sum.times(scale);
        }
        if y >= radius {
            for (sum, value) in sums.iter_mut().zip(&scratch[(y - radius) * width..]) {
                *sum = sum.minus(*value);
            }
            count -= 1;
        }
    }
}

/// Largest value in a (2r+1)² window. Pass negated values for the smallest.
pub(crate) fn dilate(
    source: &[f32],
    out: &mut Vec<f32>,
    scratch: &mut Vec<f32>,
    width: usize,
    height: usize,
    radius: usize,
) {
    scratch.clear();
    scratch.extend_from_slice(source);
    for (row, target) in source
        .chunks_exact(width)
        .zip(scratch.chunks_exact_mut(width))
    {
        for shift in 1..=radius.min(width - 1) {
            for (value, other) in target[shift..].iter_mut().zip(row) {
                *value = value.max(*other);
            }
            for (value, other) in target.iter_mut().zip(&row[shift..]) {
                *value = value.max(*other);
            }
        }
    }
    out.clear();
    out.extend_from_slice(scratch);
    for shift in 1..=radius.min(height - 1) {
        let offset = shift * width;
        for (value, other) in out[offset..].iter_mut().zip(scratch.iter()) {
            *value = value.max(*other);
        }
        for (value, other) in out.iter_mut().zip(&scratch[offset..]) {
            *value = value.max(*other);
        }
    }
}

/// The mean of `value` over the clamped (2r+1)² window of each `wanted` pixel,
/// handed to `out`. An outline is a small part of a picture, so this costs far
/// less than [`box_blur`] over all of it.
pub(crate) fn means_where<const N: usize>(
    wanted: &[bool],
    width: usize,
    height: usize,
    radius: usize,
    value: impl Fn(usize) -> [f32; N],
    mut out: impl FnMut(usize, [f32; N]),
) {
    let window = 2 * radius + 1;
    let mut columns = vec![[0.0f32; N]; window];
    for (y, row) in wanted.chunks_exact(width).enumerate() {
        let rows = y.saturating_sub(radius)..(y + radius + 1).min(height);
        let column = |x: usize| {
            let mut sum = [0.0f32; N];
            for line in rows.clone() {
                let value = value(line * width + x);
                for (sum, value) in sum.iter_mut().zip(value) {
                    *sum += value;
                }
            }
            sum
        };
        // Columns up to here are in the ring.
        let mut known = 0;
        for x in (0..width).filter(|&x| row[x]) {
            let (from, to) = (x.saturating_sub(radius), (x + radius + 1).min(width));
            for next in known.max(from)..to {
                columns[next % window] = column(next);
            }
            known = to;
            let mut sum = [0.0f32; N];
            for at in from..to {
                for (sum, value) in sum.iter_mut().zip(&columns[at % window]) {
                    *sum += value;
                }
            }
            let share = 1.0 / ((to - from) * rows.len()) as f32;
            out(y * width + x, sum.map(|sum| sum * share));
        }
    }
}

/// The pixels within `radius` of a marked one, in a square.
pub(crate) fn grow(marked: &[bool], width: usize, height: usize, radius: usize) -> Vec<bool> {
    let mut across = vec![false; marked.len()];
    for (row, out) in marked
        .chunks_exact(width)
        .zip(across.chunks_exact_mut(width))
    {
        // Runs keep this quick: an outline crosses a row a few times.
        let mut x = 0;
        while let Some(start) = row[x..].iter().position(|marked| *marked) {
            let start = x + start;
            let end = row[start..]
                .iter()
                .position(|marked| !*marked)
                .map_or(width, |length| start + length);
            out[start.saturating_sub(radius)..(end + radius).min(width)].fill(true);
            x = end;
        }
    }
    let mut grown = across.clone();
    for shift in 1..=radius.min(height - 1) {
        let offset = shift * width;
        for (value, other) in grown[offset..].iter_mut().zip(&across) {
            *value |= *other;
        }
        for (value, other) in grown.iter_mut().zip(&across[offset..]) {
            *value |= *other;
        }
    }
    grown
}

/// Where each output position reads from when scaling with linear
/// interpolation: the left sample, the right sample and the right one's share.
pub(crate) fn linear_steps(from: usize, to: usize) -> Vec<(usize, usize, f32)> {
    let last = from - 1;
    (0..to)
        .map(|i| {
            let at = ((i as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, last as f32);
            let left = at as usize;
            (left, (left + 1).min(last), at - left as f32)
        })
        .collect()
}

/// Averages `shrink` × `shrink` blocks into one value each.
fn reduce(source: &Plane, shrink: usize) -> Plane {
    let mut small = Plane::new(source.width / shrink, source.height / shrink);
    let share = 1.0 / (shrink * shrink) as f32;
    for (y, row) in small.data.chunks_exact_mut(small.width).enumerate() {
        for (x, value) in row.iter_mut().enumerate() {
            let sum: f32 = (0..shrink)
                .map(|line| {
                    let start = (y * shrink + line) * source.width + x * shrink;
                    source.data[start..start + shrink].iter().sum::<f32>()
                })
                .sum();
            *value = sum * share;
        }
    }
    small
}

/// Reads `source` at the given columns and rows, linearly.
fn sample(source: &Plane, columns: &[(usize, usize, f32)], rows: &[(usize, usize, f32)]) -> Plane {
    let mut out = Plane::new(columns.len(), rows.len());
    for (row, &(top, bottom, share)) in out.data.chunks_exact_mut(columns.len()).zip(rows) {
        let top = &source.data[top * source.width..][..source.width];
        let bottom = &source.data[bottom * source.width..][..source.width];
        for (value, &(left, right, across)) in row.iter_mut().zip(columns) {
            let upper = top[left] + (top[right] - top[left]) * across;
            let lower = bottom[left] + (bottom[right] - bottom[left]) * across;
            *value = upper + (lower - upper) * share;
        }
    }
    out
}

/// Linear scaling. Shrinking by more than two averages first, so detail
/// between the samples still counts.
pub(crate) fn scale(source: &Plane, width: usize, height: usize) -> Plane {
    let shrink = (source.width / width.max(1)).min(source.height / height.max(1));
    if shrink >= 2 {
        return scale(&reduce(source, shrink), width, height);
    }
    sample(
        source,
        &linear_steps(source.width, width),
        &linear_steps(source.height, height),
    )
}

/// Lays a mask that covers `region` of a frame onto a `w` × `h` plane of the
/// whole frame. Outside the region is zero.
pub(crate) fn place(
    mask: Plane,
    region: Region,
    frame: (usize, usize),
    w: usize,
    h: usize,
) -> Vec<f32> {
    // Mask pixels to a plane pixel.
    let across = mask.width * frame.0 / (region.width * w).max(1);
    let down = mask.height * frame.1 / (region.height * h).max(1);
    let shrink = across.min(down).min(mask.width).min(mask.height);
    let mask = if shrink >= 2 {
        reduce(&mask, shrink)
    } else {
        mask
    };
    let steps = |of: usize,
                 start: usize,
                 length: usize,
                 whole: usize,
                 to: usize|
     -> Vec<Option<(usize, usize, f32)>> {
        (0..to)
            .map(|i| {
                let at = (i as f32 + 0.5) * whole as f32 / to as f32 - start as f32;
                (0.0..=length as f32).contains(&at).then(|| {
                    let at = (at * of as f32 / length as f32 - 0.5).clamp(0.0, (of - 1) as f32);
                    (at as usize, (at as usize + 1).min(of - 1), at.fract())
                })
            })
            .collect()
    };
    let columns = steps(mask.width, region.x, region.width, frame.0, w);
    let rows = steps(mask.height, region.y, region.height, frame.1, h);
    let first = |steps: &[Option<_>]| steps.iter().position(Option::is_some).unwrap_or(0);
    let (left, top) = (first(&columns), first(&rows));
    let columns: Vec<_> = columns.into_iter().flatten().collect();
    let rows: Vec<_> = rows.into_iter().flatten().collect();
    let mut out = vec![0.0; w * h];
    if columns.is_empty() {
        return out;
    }
    let inner = sample(&mask, &columns, &rows);
    for (y, row) in inner.data.chunks_exact(inner.width).enumerate() {
        out[(top + y) * w + left..][..inner.width].copy_from_slice(row);
    }
    out
}

pub(crate) fn smoothstep(value: f32, low: f32, high: f32) -> f32 {
    let t = ((value - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_blur_matches_a_direct_mean() {
        let (width, height, radius) = (13, 9, 2);
        let source: Vec<f32> = (0..width * height)
            .map(|i| ((i * 37) % 23) as f32)
            .collect();
        let mut blurred = source.clone();
        box_blur(&mut blurred, &mut Vec::new(), width, height, radius);
        for y in 0..height {
            for x in 0..width {
                // Each axis averages over the samples it has.
                let rows = y.saturating_sub(radius)..(y + radius + 1).min(height);
                let columns = x.saturating_sub(radius)..(x + radius + 1).min(width);
                let count = (rows.len() * columns.len()) as f32;
                let sum: f32 = rows
                    .flat_map(|r| columns.clone().map(move |c| (r, c)))
                    .map(|(r, c)| source[r * width + c])
                    .sum();
                assert!((blurred[y * width + x] - sum / count).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn four_at_once_equals_one_by_one() {
        let (width, height) = (11, 8);
        let plane = |seed: usize| -> Vec<f32> {
            (0..width * height)
                .map(|i| ((i * seed) % 17) as f32)
                .collect()
        };
        let mut planes = [3, 5, 7, 11].map(plane);
        let mut quads: Vec<Quad> = (0..width * height)
            .map(|i| [0, 1, 2, 3].map(|c| planes[c][i]))
            .collect();
        box_blur(&mut quads, &mut Vec::new(), width, height, 2);
        for (c, plane) in planes.iter_mut().enumerate() {
            box_blur(plane, &mut Vec::new(), width, height, 2);
            assert!(plane
                .iter()
                .zip(&quads)
                .all(|(one, four)| (one - four[c]).abs() < 1e-4));
        }
    }

    #[test]
    fn a_window_wider_than_the_image_is_its_mean() {
        let mut values = vec![1.0, 2.0, 3.0, 6.0];
        box_blur(&mut values, &mut Vec::new(), 2, 2, 9);
        assert!(
            values.iter().all(|value| (value - 3.0).abs() < 1e-5),
            "{values:?}"
        );
    }

    #[test]
    fn means_of_some_pixels_match_the_blur() {
        let (w, h) = (23, 11);
        let source: Vec<f32> = (0..w * h).map(|i| ((i * 37) % 101) as f32).collect();
        let wanted: Vec<bool> = (0..w * h).map(|i| i % 7 < 3 || i / w == 10).collect();
        for radius in [1, 2, 6] {
            let mut blurred = source.clone();
            box_blur(&mut blurred, &mut Vec::new(), w, h, radius);
            let mut seen = 0;
            means_where(
                &wanted,
                w,
                h,
                radius,
                |i| [source[i], 1.0],
                |i, [mean, one]| {
                    assert!(
                        wanted[i] && (mean - blurred[i]).abs() < 1e-3 && (one - 1.0).abs() < 1e-6
                    );
                    seen += 1;
                },
            );
            assert_eq!(seen, wanted.iter().filter(|wanted| **wanted).count());
        }
    }

    #[test]
    fn grow_marks_what_dilate_reaches() {
        let (w, h) = (23, 11);
        let marked: Vec<bool> = (0..w * h).map(|i| (i * 13) % 97 == 0).collect();
        let plane: Vec<f32> = marked
            .iter()
            .map(|marked| f32::from(u8::from(*marked)))
            .collect();
        for radius in [1, 3, 12] {
            let mut out = Vec::new();
            dilate(&plane, &mut out, &mut Vec::new(), w, h, radius);
            let out: Vec<bool> = out.iter().map(|value| *value > 0.5).collect();
            assert_eq!(grow(&marked, w, h, radius), out);
        }
    }

    #[test]
    fn dilate_grows_a_point_into_a_square() {
        let mut source = vec![0.0; 49];
        source[24] = 1.0;
        let mut out = Vec::new();
        dilate(&source, &mut out, &mut Vec::new(), 7, 7, 2);
        assert_eq!(out.iter().filter(|value| **value == 1.0).count(), 25);
        assert_eq!((out[0], out[16]), (0.0, 1.0));
    }

    #[test]
    fn a_mask_of_a_part_lands_on_that_part() {
        let mut mask = Plane::new(256, 256);
        mask.data.fill(1.0);
        let region = Region {
            x: 480,
            y: 0,
            width: 240,
            height: 270,
        };
        let out = place(mask, region, (960, 540), 320, 180);
        for (i, value) in out.iter().enumerate() {
            let inside = (160..240).contains(&(i % 320)) && i / 320 < 90;
            assert_eq!(
                *value,
                f32::from(u8::from(inside)),
                "at {}, {}",
                i % 320,
                i / 320
            );
        }
    }

    #[test]
    fn scaling_keeps_flat_areas_flat_both_ways() {
        let mut plane = Plane::new(40, 30);
        plane.data.fill(0.25);
        for (width, height) in [(7, 5), (90, 61)] {
            assert!(scale(&plane, width, height)
                .data
                .iter()
                .all(|value| (value - 0.25).abs() < 1e-5));
        }
    }
}
