//! Clean-up of a fresh mask before it is steadied: a model's half-sure patches
//! away from the person (a chair back, a cushion, a coat on a hook) go, and its
//! half-sure pockets inside the person (a printed logo, glare on glasses) close.
//!
//! Cap does the same to its masks (`crates/camera-effects/src/mask_refinement.rs`,
//! AGPLv3, read for behaviour only); the rules and the code here are our own.

/// Where a mask value counts as person.
const PERSON: f32 = 0.5;
/// A patch apart from the largest stays when it is this large a share of it,
/// or when the model is this sure of it: a second person, or a raised hand.
const PATCH_SHARE: usize = 8;
const PATCH_SURE: f32 = 0.85;
/// A pocket closes when it is smaller than one pixel in this many, and the
/// model was not sure it saw the room there.
const POCKET_SHARE: usize = 250;
const POCKET_UNSURE: f32 = 0.15;

pub(crate) fn tidy(mask: &mut [f32], w: usize, h: usize) {
    let patches = regions(mask, w, h, |value| value >= PERSON);
    let largest = patches
        .iter()
        .map(|patch| patch.pixels.len())
        .max()
        .unwrap_or(0);
    for patch in &patches {
        if patch.pixels.len() * PATCH_SHARE < largest && patch.mean < PATCH_SURE {
            patch.pixels.iter().for_each(|&i| mask[i as usize] = 0.0);
        }
    }
    for pocket in regions(mask, w, h, |value| value < PERSON) {
        if !pocket.at_border
            && pocket.pixels.len() * POCKET_SHARE < mask.len()
            && pocket.mean > POCKET_UNSURE
        {
            pocket.pixels.iter().for_each(|&i| mask[i as usize] = 1.0);
        }
    }
}

struct Region {
    pixels: Vec<u32>,
    mean: f32,
    at_border: bool,
}

/// The 4-connected regions of pixels that `belongs` accepts.
fn regions(mask: &[f32], w: usize, h: usize, belongs: impl Fn(f32) -> bool) -> Vec<Region> {
    let mut open: Vec<bool> = mask.iter().map(|value| belongs(*value)).collect();
    let mut found = Vec::new();
    for start in 0..open.len() {
        if !open[start] {
            continue;
        }
        open[start] = false;
        let mut region = Region {
            pixels: vec![start as u32],
            mean: 0.0,
            at_border: false,
        };
        let mut next = 0;
        while let Some(&pixel) = region.pixels.get(next) {
            next += 1;
            let i = pixel as usize;
            let (x, y) = (i % w, i / w);
            region.mean += mask[i];
            region.at_border |= x == 0 || y == 0 || x == w - 1 || y == h - 1;
            let around = [
                (x > 0, i.wrapping_sub(1)),
                (x + 1 < w, i + 1),
                (y > 0, i.wrapping_sub(w)),
                (y + 1 < h, i + w),
            ];
            for (inside, n) in around {
                if inside && std::mem::take(&mut open[n]) {
                    region.pixels.push(n as u32);
                }
            }
        }
        region.mean /= region.pixels.len() as f32;
        found.push(region);
    }
    found
}
