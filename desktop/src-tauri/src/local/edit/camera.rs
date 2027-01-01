//! Zoom on clicks: where the camera looks at every moment of the edited
//! video. The rules are the web editor's (`lib/editZoomCamera.ts`): the camera
//! goes to where somebody clicks and never chases the pointer, zoom and aim
//! follow a spring, and it zooms about an anchor that keeps its place, so the
//! picture never leaves the frame. It runs on the edited video's clock, so a
//! cut does not make it jump.

/// Clicks closer together than this share one zoom.
const TOGETHER_MS: f64 = 2_900.0;
const BEFORE_MS: f64 = 800.0;
const AFTER_MS: f64 = 1_900.0;
/// The zoom is out again before the video ends.
const END_MS: f64 = 800.0;
const AMOUNT: f64 = 1.8;
/// Longer than the springs need to come to rest after a zoom.
const SETTLE_MS: f64 = 1_800.0;
/// A click this far from the middle, as part of the view, turns the camera.
const TURN: f64 = 0.32;

const STIFFNESS: f64 = 200.0;
const DAMPING: f64 = 40.0;
const MASS: f64 = 2.25;
const STEP_S: f64 = 1.0 / 480.0;
/// Without it a spring jolts at the start of a move.
const SMOOTHING_S: f64 = 0.06;

/// A click in the edited video: when, and where as parts of the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Click {
    pub ms: f64,
    pub x: f64,
    pub y: f64,
}

/// What of the frame is seen, as parts of it. `size` 1 is all of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    pub x: f64,
    pub y: f64,
    pub size: f64,
}

impl View {
    /// Where a place in the frame is seen, both as parts of the frame. `None`
    /// when it is outside the view.
    pub(crate) fn shows(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (x, y) = ((x - self.x) / self.size, (y - self.y) / self.size);
        ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some((x, y))
    }
}

pub(crate) const WHOLE: View = View { x: 0.0, y: 0.0, size: 1.0 };

#[derive(Clone)]
struct Shot {
    start_ms: f64,
    end_ms: f64,
    /// When the camera turns to which anchor, the first at the start.
    aims: Vec<(f64, f64, f64)>,
}

#[derive(Clone, Copy, Default)]
struct Spring {
    at: f64,
    speed: f64,
    /// The target after the low-pass.
    aim: f64,
}

impl Spring {
    fn step(&mut self, target: f64) {
        self.aim += (target - self.aim) * (1.0 - (-STEP_S / SMOOTHING_S).exp());
        let force = STIFFNESS * (self.aim - self.at) - DAMPING * self.speed;
        self.speed += force / MASS * STEP_S;
        self.at += self.speed * STEP_S;
    }

    fn rest(at: f64) -> Self {
        Self { at, speed: 0.0, aim: at }
    }
}

/// Cheapest when asked for later and later times.
#[derive(Clone)]
pub(crate) struct Camera {
    shots: Vec<Shot>,
    /// The simulation's place: steps since the shot's start.
    shot: usize,
    now_ms: f64,
    zoom: Spring,
    x: Spring,
    y: Spring,
}

impl Camera {
    pub(crate) fn new(clicks: &[Click], duration_ms: f64) -> Self {
        let mut clicks: Vec<Click> = clicks
            .iter()
            .filter(|c| [c.ms, c.x, c.y].iter().all(|v| v.is_finite()) && (0.0..=1.0).contains(&c.x) && (0.0..=1.0).contains(&c.y))
            .copied()
            .collect();
        clicks.sort_by(|a, b| a.ms.total_cmp(&b.ms));
        let mut groups: Vec<Vec<Click>> = Vec::new();
        for click in clicks {
            match groups.last_mut() {
                Some(group) if group.last().is_some_and(|last| click.ms - last.ms <= TOGETHER_MS) => group.push(click),
                _ => groups.push(vec![click]),
            }
        }
        let shots = groups
            .iter()
            .filter_map(|group| {
                let (first, last) = (group.first()?, group.last()?);
                let start_ms = (first.ms - BEFORE_MS).max(0.0);
                let end_ms = (last.ms + AFTER_MS).min(duration_ms - END_MS);
                // Too close to the end to zoom in and out again.
                (end_ms - first.ms >= END_MS).then(|| Shot { start_ms, end_ms, aims: aims(group, start_ms) })
            })
            .collect();
        Self::from_shots(shots)
    }

    fn from_shots(shots: Vec<Shot>) -> Self {
        Self { shots, shot: 0, now_ms: 0.0, zoom: Spring::rest(1.0), x: Spring::rest(0.5), y: Spring::rest(0.5) }
    }

    pub(crate) fn is_still(&self) -> bool {
        self.shots.is_empty()
    }

    /// Whether the picture can change at `ms` with nothing new on screen.
    pub(crate) fn moves_at(&self, ms: f64) -> bool {
        self.shots.iter().any(|s| (s.start_ms..s.end_ms + SETTLE_MS).contains(&ms))
    }

    /// The next time after `ms` at which it starts to move.
    pub(crate) fn next_start(&self, ms: f64) -> Option<f64> {
        self.shots.iter().map(|s| s.start_ms).find(|start| *start > ms)
    }

    pub(crate) fn at(&mut self, ms: f64) -> View {
        if ms < self.now_ms {
            let shots = std::mem::take(&mut self.shots);
            *self = Self::from_shots(shots);
        }
        while self.now_ms < ms {
            if !self.moves_at(self.now_ms) {
                self.zoom = Spring::rest(1.0);
                // Nothing happens until the next zoom.
                match self.next_start(self.now_ms) {
                    Some(start) if start < ms => self.now_ms = start,
                    _ => {
                        self.now_ms = ms;
                        break;
                    }
                }
            }
            self.now_ms += STEP_S * 1000.0;
            while self.shots.get(self.shot).is_some_and(|s| self.now_ms >= s.end_ms) {
                self.shot += 1;
            }
            let active = self.shots.get(self.shot).filter(|s| self.now_ms >= s.start_ms);
            if let Some(shot) = active {
                let aim = shot.aims.iter().rev().find(|(from, ..)| *from <= self.now_ms).or(shot.aims.first());
                let (x, y) = aim.map_or((0.5, 0.5), |(_, x, y)| (*x, *y));
                if self.zoom.at <= 1.0005 {
                    // Aimed before it zooms in, so it goes straight there.
                    (self.x, self.y) = (Spring::rest(x), Spring::rest(y));
                } else {
                    self.x.step(x);
                    self.y.step(y);
                }
            } else {
                let (x, y) = (self.x.aim, self.y.aim);
                self.x.step(x);
                self.y.step(y);
            }
            self.zoom.step(if active.is_some() { AMOUNT } else { 1.0 });
        }
        let zoom = self.zoom.at.max(1.0);
        if zoom < 1.0005 {
            return WHOLE;
        }
        let size = 1.0 / zoom;
        View { x: self.x.at.clamp(0.0, 1.0) * (1.0 - size), y: self.y.at.clamp(0.0, 1.0) * (1.0 - size), size }
    }
}

/// The anchors for a group of clicks. One that is well inside the view the
/// camera has already does not turn it.
fn aims(group: &[Click], start_ms: f64) -> Vec<(f64, f64, f64)> {
    let size = 1.0 / AMOUNT;
    let centre = |v: f64| v.clamp(size / 2.0, 1.0 - size / 2.0);
    // The anchor that puts the middle of the full zoom on this point.
    let anchor = |v: f64| ((v - size / 2.0) / (1.0 - size)).clamp(0.0, 1.0);
    let mut out: Vec<(f64, f64, f64)> = Vec::new();
    let mut now: Option<(f64, f64)> = None;
    for click in group {
        let turn = now.is_none_or(|(x, y)| (click.x - x).abs() > TURN * size || (click.y - y).abs() > TURN * size);
        if turn {
            let to = (centre(click.x), centre(click.y));
            if now != Some(to) {
                // It is there when the click comes.
                let from = if out.is_empty() { start_ms } else { click.ms - 750.0 };
                out.push((from, anchor(to.0), anchor(to.1)));
            }
            now = Some(to);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(ms: f64, x: f64, y: f64) -> Click {
        Click { ms, x, y }
    }

    fn views(clicks: &[Click], duration_ms: f64) -> Vec<(f64, View)> {
        let mut camera = Camera::new(clicks, duration_ms);
        (0..(duration_ms / 1000.0 * 60.0) as usize).map(|i| i as f64 * 1000.0 / 60.0).map(|ms| (ms, camera.at(ms))).collect()
    }

    #[test]
    fn it_is_zoomed_in_on_the_click_and_out_at_both_ends() {
        let views = views(&[click(5_000.0, 0.7, 0.4)], 12_000.0);
        assert_eq!(views[0].1, WHOLE);
        assert_eq!(views.last().unwrap().1, WHOLE);
        let (_, at) = views.iter().find(|(ms, _)| *ms >= 5_600.0).unwrap();
        assert!((at.size - 1.0 / AMOUNT).abs() < 0.02, "{at:?}");
        assert!((at.x + at.size / 2.0 - 0.7).abs() < 0.02 && (at.y + at.size / 2.0 - 0.4).abs() < 0.02, "{at:?}");
        assert!(views.iter().filter(|(ms, _)| *ms < 4_150.0 || *ms > 8_800.0).all(|(_, v)| *v == WHOLE));
    }

    #[test]
    fn it_never_leaves_the_frame_and_never_jumps() {
        let clicks = [click(2_000.0, 0.01, 0.99), click(4_000.0, 0.99, 0.02), click(4_200.0, 0.98, 0.05), click(20_000.0, 0.5, 0.5)];
        let views = views(&clicks, 30_000.0);
        for pair in views.windows(2) {
            let (a, b) = (pair[0].1, pair[1].1);
            for v in [a, b] {
                assert!(v.x >= 0.0 && v.y >= 0.0 && v.x + v.size <= 1.000_001 && v.y + v.size <= 1.000_001, "{v:?}");
            }
            assert!((a.x - b.x).abs() < 0.03 && (a.size - b.size).abs() < 0.03, "at {}: {a:?} {b:?}", pair[0].0);
        }
        // Both clicks of the first zoom are seen when they happen.
        for c in &clicks[..2] {
            let (_, v) = views.iter().find(|(ms, _)| *ms >= c.ms).unwrap();
            assert!(v.size < 0.7 && (v.x..=v.x + v.size).contains(&c.x) && (v.y..=v.y + v.size).contains(&c.y), "{c:?} {v:?}");
        }
    }

    #[test]
    fn a_click_at_the_very_end_or_outside_the_picture_is_left_alone() {
        assert!(Camera::new(&[click(9_500.0, 0.5, 0.5), click(3_000.0, 1.4, 0.5)], 10_000.0).is_still());
    }

    #[test]
    fn where_it_is_does_not_depend_on_how_often_it_is_asked() {
        let clicks = [click(3_000.0, 0.8, 0.8), click(5_000.0, 0.2, 0.3)];
        let often = views(&clicks, 10_000.0);
        let mut camera = Camera::new(&clicks, 10_000.0);
        for (ms, view) in often.iter().step_by(37) {
            let once = camera.at(*ms);
            assert!((once.x - view.x).abs() < 0.01 && (once.size - view.size).abs() < 0.01, "at {ms}: {once:?} {view:?}");
        }
    }
}
