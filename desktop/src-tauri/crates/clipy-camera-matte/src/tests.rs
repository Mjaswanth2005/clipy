//! A drawn person (a disc) in front of a drawn room, with a mask that is soft
//! and a little too large, as the models' masks are.

use super::*;

const WIDTH: usize = 320;
const HEIGHT: usize = 180;
const SKIN: [u8; 3] = [200, 150, 120];
const RADIUS: f32 = 50.0;

struct Scene {
    centre: f32,
    room: fn(usize, usize) -> [u8; 3],
    /// Added to the mask's radius, to make it wobble.
    wobble: f32,
}

impl Scene {
    fn new(room: fn(usize, usize) -> [u8; 3]) -> Self {
        Self {
            centre: 160.0,
            room,
            wobble: 0.0,
        }
    }

    fn inside(&self, x: usize, y: usize) -> f32 {
        let (dx, dy) = (x as f32 + 0.5 - self.centre, y as f32 + 0.5 - 90.0);
        RADIUS - (dx * dx + dy * dy).sqrt()
    }

    fn coverage(&self, x: usize, y: usize) -> f32 {
        (self.inside(x, y) + 0.5).clamp(0.0, 1.0)
    }

    fn frame(&self, order: Order) -> Vec<u8> {
        (0..WIDTH * HEIGHT)
            .flat_map(|i| {
                let (x, y) = (i % WIDTH, i / WIDTH);
                let (cover, room) = (self.coverage(x, y), (self.room)(x, y));
                let [r, g, b] = [0, 1, 2].map(|c| {
                    (f32::from(SKIN[c]) * cover + f32::from(room[c]) * (1.0 - cover)).round() as u8
                });
                match order {
                    Order::Rgba => [r, g, b, 255],
                    Order::Bgra => [b, g, r, 255],
                }
            })
            .collect()
    }

    /// 128 × 72, edge blurred over a dozen frame pixels.
    fn mask(&self) -> Vec<u8> {
        (0..128 * 72)
            .map(|i| {
                let inside = self.inside((i % 128) * 5 / 2 + 1, (i / 128) * 5 / 2 + 1);
                ((((inside + 2.0 + self.wobble) / 12.0) + 0.5).clamp(0.0, 1.0) * 255.0) as u8
            })
            .collect()
    }

    fn run(&self, matte: &mut Matte, backdrop: Backdrop<'_>, index: u64) -> Vec<u8> {
        let mut frame = self.frame(Order::Rgba);
        let mask = self.mask();
        let mask = Mask {
            data: &mask,
            width: 128,
            height: 72,
            stride: 128,
            region: Region::whole(WIDTH, HEIGHT),
        };
        let at = Duration::from_millis(index * 33);
        assert!(matte.composite(
            &mut frame,
            WIDTH,
            HEIGHT,
            WIDTH * 4,
            Order::Rgba,
            mask,
            backdrop,
            at
        ));
        frame
    }
}

fn red_room(_: usize, _: usize) -> [u8; 3] {
    [170, 30, 30]
}

fn plain_room(x: usize, _: usize) -> [u8; 3] {
    if x % 40 < 20 {
        [70, 80, 90]
    } else {
        [40, 60, 50]
    }
}

fn green_screen(_: usize, _: usize) -> [u8; 3] {
    [40, 180, 60]
}

fn green_wall_and_door(x: usize, _: usize) -> [u8; 3] {
    if x > 270 {
        [210, 200, 195]
    } else {
        [40, 180, 60]
    }
}

fn pixel(frame: &[u8], x: usize, y: usize) -> [u8; 4] {
    let at = (y * WIDTH + x) * 4;
    [frame[at], frame[at + 1], frame[at + 2], frame[at + 3]]
}

/// Mean and largest difference between the cut-out's alpha and the truth.
fn error(scene: &Scene, frame: &[u8]) -> f32 {
    let edge: Vec<f32> = (0..WIDTH * HEIGHT)
        .filter(|i| scene.inside(i % WIDTH, i / WIDTH).abs() < 12.0)
        .map(|i| (scene.coverage(i % WIDTH, i / WIDTH) - f32::from(frame[i * 4 + 3]) / 255.0).abs())
        .collect();
    edge.iter().sum::<f32>() / edge.len() as f32
}

#[test]
fn the_edge_lands_on_the_person_and_beats_the_mask() {
    let scene = Scene::new(plain_room);
    let mut matte = Matte::default();
    let out = (0..6)
        .map(|i| scene.run(&mut matte, Backdrop::Clear, i))
        .last()
        .unwrap();
    assert_eq!(pixel(&out, 160, 90), [SKIN[0], SKIN[1], SKIN[2], 255]);
    assert_eq!(pixel(&out, 20, 90), [0, 0, 0, 0]);
    let error = error(&scene, &out);
    assert!(error < 0.03, "edge error {error}");
}

#[test]
fn a_wobbling_mask_gives_a_steady_edge() {
    let mut scene = Scene::new(plain_room);
    let mut matte = Matte::default();
    let mut outs = Vec::new();
    let mut masks = Vec::new();
    for i in 0..20 {
        scene.wobble = if i % 2 == 0 { 2.5 } else { -2.5 };
        masks.push(scene.mask());
        outs.push(scene.run(&mut matte, Backdrop::Clear, i));
    }
    let change = |a: &[u8], b: &[u8]| {
        let changes: Vec<f32> = a
            .iter()
            .zip(b)
            .map(|(a, b)| f32::from(a.abs_diff(*b)))
            .filter(|c| *c > 0.0)
            .collect();
        changes.iter().sum::<f32>()
    };
    let alpha = |frame: &[u8]| {
        frame
            .iter()
            .skip(3)
            .step_by(4)
            .copied()
            .collect::<Vec<u8>>()
    };
    // The frame has 6.25 pixels for each mask pixel.
    let raw = change(&masks[18], &masks[19]) * 6.25;
    let ours = change(&alpha(&outs[18]), &alpha(&outs[19]));
    assert!(ours < raw * 0.1, "{ours} against {raw}");
}

#[test]
fn a_moving_person_leaves_no_trail() {
    let mut scene = Scene::new(plain_room);
    let mut matte = Matte::default();
    let mut worst = 0.0f32;
    for i in 0..24 {
        scene.centre = 110.0 + 5.0 * i as f32;
        let out = scene.run(&mut matte, Backdrop::Clear, i);
        if i > 2 {
            worst = worst.max(error(&scene, &out));
            let left = scene.centre - RADIUS - 14.0;
            if left > 0.0 {
                assert!(pixel(&out, left as usize, 90)[3] < 20, "trail at frame {i}");
            }
        }
    }
    assert!(worst < 0.09, "edge error while moving {worst}");
}

#[test]
fn the_old_room_does_not_colour_the_edge() {
    let scene = Scene::new(red_room);
    let mut matte = Matte::default();
    let white = vec![255u8; WIDTH * HEIGHT * 4];
    let out = (0..6)
        .map(|i| scene.run(&mut matte, Backdrop::Image(&white), i))
        .last()
        .unwrap();
    // Skin over white: green never falls far below red. Red room left in the
    // edge would pull it down.
    let reddest = out
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| i32::from(p[0]) - i32::from(p[1]))
        .max()
        .unwrap();
    assert!(
        reddest <= i32::from(SKIN[0] - SKIN[1]) + 30,
        "red fringe: {reddest}"
    );
}

#[test]
fn a_blurred_room_has_no_glow_of_the_person() {
    let scene = Scene::new(|_, _| [30, 30, 40]);
    let mut matte = Matte::default();
    let out = (0..4)
        .map(|i| scene.run(&mut matte, Backdrop::Blur(0.075), i))
        .last()
        .unwrap();
    // Five pixels off the outline, where a plain blur would be a third skin.
    let beside = pixel(&out, (160.0 - RADIUS - 5.0) as usize, 90);
    assert!(beside[0] < 45, "{beside:?}");
    assert_eq!(beside[3], 255);
}

#[test]
fn a_green_screen_is_found_and_keeps_hair_the_mask_missed() {
    let scene = Scene::new(green_screen);
    let mut matte = Matte::default();
    let mut out = Vec::new();
    for i in 0..20 {
        let mut frame = scene.frame(Order::Rgba);
        // A lock of hair two pixels thick, standing out from the head.
        for x in 160..162 {
            for y in 30..42 {
                frame[(y * WIDTH + x) * 4..][..3].copy_from_slice(&[40, 30, 25]);
            }
        }
        let mask = scene.mask();
        let mask = Mask {
            data: &mask,
            width: 128,
            height: 72,
            stride: 128,
            region: Region::whole(WIDTH, HEIGHT),
        };
        assert!(matte.composite(
            &mut frame,
            WIDTH,
            HEIGHT,
            WIDTH * 4,
            Order::Rgba,
            mask,
            Backdrop::Clear,
            Duration::from_millis(i * 33)
        ));
        out = frame;
    }
    assert!(matte.screen_found());
    assert!(
        pixel(&out, 160, 34)[3] > 200,
        "hair {:?}",
        pixel(&out, 160, 34)
    );
    assert_eq!(pixel(&out, 165, 34)[3], 0);
    let greenest = out
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| i32::from(p[1]) - i32::from(p[0].max(p[2])))
        .max()
        .unwrap();
    assert!(greenest <= 2, "green left over: {greenest}");
}

#[test]
fn a_green_wall_with_a_door_is_a_room() {
    let scene = Scene::new(green_wall_and_door);
    let mut matte = Matte::default();
    (0..20).for_each(|i| {
        scene.run(&mut matte, Backdrop::Clear, i);
    });
    assert!(!matte.screen_found());
}

#[test]
fn a_moved_camera_is_noticed() {
    let mut scene = Scene::new(plain_room);
    let mut matte = Matte::default();
    (0..10).for_each(|i| {
        scene.run(&mut matte, Backdrop::Clear, i);
    });
    scene.room = |x, _| {
        if x % 40 < 20 {
            [220, 210, 190]
        } else {
            [90, 40, 120]
        }
    };
    let out = (10..16)
        .map(|i| scene.run(&mut matte, Backdrop::Clear, i))
        .last()
        .unwrap();
    let error = error(&scene, &out);
    assert!(error < 0.05, "edge error after the move {error}");
}

#[test]
fn both_byte_orders_give_the_same_picture() {
    let scene = Scene::new(plain_room);
    let mask = scene.mask();
    let mask = Mask {
        data: &mask,
        width: 128,
        height: 72,
        stride: 128,
        region: Region::whole(WIDTH, HEIGHT),
    };
    let mut frames = [Order::Rgba, Order::Bgra].map(|order| {
        let mut frame = scene.frame(order);
        assert!(Matte::default().composite(
            &mut frame,
            WIDTH,
            HEIGHT,
            WIDTH * 4,
            order,
            mask,
            Backdrop::Blur(0.05),
            Duration::ZERO
        ));
        frame
    });
    frames[1]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| p.swap(0, 2));
    assert!(frames[0] == frames[1]);
}

#[test]
fn row_padding_is_left_alone_and_a_large_frame_is_split_cleanly() {
    let (width, height, stride) = (1280, 960, 1280 * 4 + 32);
    let mut frame = vec![90u8; stride * height];
    let mask: Vec<u8> = (0..64 * 48)
        .map(|i| if i % 64 < 32 { 255 } else { 0 })
        .collect();
    let mask = Mask {
        data: &mask,
        width: 64,
        height: 48,
        stride: 64,
        region: Region::whole(width, height),
    };
    assert!(Matte::default().composite(
        &mut frame,
        width,
        height,
        stride,
        Order::Rgba,
        mask,
        Backdrop::Clear,
        Duration::ZERO
    ));
    for row in frame.chunks(stride) {
        assert_eq!(row[..4], [90, 90, 90, 255]);
        assert_eq!(row[width * 4 - 4..width * 4], [0; 4]);
        assert!(row[width * 4..].iter().all(|byte| *byte == 90));
    }
}

#[test]
fn buffers_that_are_too_small_are_refused_untouched() {
    let mask = [255u8; 16];
    let good = Mask {
        data: &mask,
        width: 4,
        height: 4,
        stride: 4,
        region: Region::whole(32, 32),
    };
    let mut matte = Matte::default();
    let mut run = |len: usize, stride: usize, mask: Mask<'_>, backdrop: Backdrop<'_>| {
        let mut frame = vec![7u8; len];
        let done = matte.composite(
            &mut frame,
            32,
            32,
            stride,
            Order::Rgba,
            mask,
            backdrop,
            Duration::ZERO,
        );
        assert!(done || frame.iter().all(|byte| *byte == 7));
        done
    };
    assert!(run(32 * 32 * 4, 128, good, Backdrop::Clear));
    assert!(!run(32 * 32 * 4 - 1, 128, good, Backdrop::Clear));
    assert!(!run(32 * 32 * 4, 127, good, Backdrop::Clear));
    assert!(!run(
        32 * 32 * 4,
        128,
        Mask { height: 5, ..good },
        Backdrop::Clear
    ));
    assert!(!run(
        32 * 32 * 4,
        128,
        Mask { width: 0, ..good },
        Backdrop::Clear
    ));
    assert!(!run(32 * 32 * 4, 128, good, Backdrop::Image(&mask)));
    let beyond = Region {
        x: 20,
        ..Region::whole(16, 16)
    };
    assert!(!run(
        32 * 32 * 4,
        128,
        Mask {
            region: beyond,
            ..good
        },
        Backdrop::Clear
    ));
}

#[test]
fn half_sure_patches_go_and_pockets_close() {
    let (w, h) = (80, 60);
    let area =
        |x: std::ops::Range<usize>, y: std::ops::Range<usize>, value: f32, mask: &mut [f32]| {
            for y in y {
                mask[y * w + x.start..y * w + x.end].fill(value);
            }
        };
    let mut mask = vec![0.0; w * h];
    area(20..50, 20..60, 1.0, &mut mask); // the person
    area(33..36, 40..43, 0.3, &mut mask); // a logo the model half missed
    area(26..29, 40..43, 0.0, &mut mask); // the room, seen through an arm
    area(60..68, 30..38, 0.6, &mut mask); // a chair back
    area(4..10, 10..18, 0.95, &mut mask); // a raised hand
    tidy::tidy(&mut mask, w, h);
    let at = |x: usize, y: usize| mask[y * w + x];
    assert_eq!(
        [at(34, 41), at(27, 41), at(64, 34), at(6, 14), at(40, 50)],
        [1.0, 0.0, 0.0, 0.95, 1.0]
    );
}

#[test]
fn a_fine_mask_is_trusted_beside_things_of_the_same_colour() {
    // Skin-coloured books: a filter that follows colours takes them for person.
    fn books(x: usize, _: usize) -> [u8; 3] {
        if x % 14 < 5 {
            SKIN
        } else {
            [60, 90, 130]
        }
    }
    let after = |model: Model| {
        let mut matte = Matte::new(model);
        let mut scene = Scene::new(books);
        let mut out = Vec::new();
        for i in 0..8 {
            scene.centre = 150.0 + i as f32;
            out = scene.frame(Order::Rgba);
            let mask: Vec<u8> = (0..WIDTH * HEIGHT)
                .map(|i| (scene.coverage(i % WIDTH, i / WIDTH) * 255.0) as u8)
                .collect();
            let mask = Mask {
                data: &mask,
                width: WIDTH,
                height: HEIGHT,
                stride: WIDTH,
                region: Region::whole(WIDTH, HEIGHT),
            };
            let at = Duration::from_millis(i * 33);
            assert!(matte.composite(
                &mut out,
                WIDTH,
                HEIGHT,
                WIDTH * 4,
                Order::Rgba,
                mask,
                Backdrop::Clear,
                at
            ));
        }
        error(&scene, &out)
    };
    let (fine, rough) = (after(Model::Fine), after(Model::Rough));
    assert!(fine < rough * 0.8, "fine {fine}, rough {rough}");
}

#[test]
fn a_green_screen_leaves_no_rim_from_the_very_first_frame() {
    let scene = Scene::new(green_screen);
    let mut matte = Matte::default();
    let out = scene.run(&mut matte, Backdrop::Clear, 0);
    assert!(matte.screen_found());
    let greenest = out
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| i32::from(p[1]) - i32::from(p[0].max(p[2])))
        .max()
        .unwrap();
    assert!(greenest <= 8, "a rim greener by {greenest}");
}
