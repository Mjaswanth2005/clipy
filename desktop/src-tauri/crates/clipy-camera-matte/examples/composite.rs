//! Runs a clip through the matte, to measure it or look at it:
//!
//! `cargo run --release --example composite -- FRAMES WIDTH HEIGHT MASKS MASK_WIDTH MASK_HEIGHT OUT [blur SHARE]`
//!
//! `FRAMES` holds raw RGBA frames, `MASKS` one 8-bit mask per frame. `OUT`
//! gets the cut-out as raw RGBA (premultiplied), or the blurred frames. Set
//! `FINE=1` for Apple Vision's masks.

use clipy_camera_matte::{Backdrop, Mask, Matte, Model, Order, Region};
use std::io::{BufReader, BufWriter, Read, Write};
use std::time::{Duration, Instant};

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let number = |i: usize| args[i].parse::<usize>().expect("a size");
    let (width, height, mask_width, mask_height) = (number(1), number(2), number(4), number(5));
    let backdrop = match args.get(7).map(String::as_str) {
        Some("blur") => Backdrop::Blur(args[8].parse().expect("a blur share")),
        _ => Backdrop::Clear,
    };
    let mut frames = BufReader::new(std::fs::File::open(&args[0])?);
    let mut masks = BufReader::new(std::fs::File::open(&args[3])?);
    let mut out = BufWriter::new(std::fs::File::create(&args[6])?);
    let mut frame = vec![0u8; width * height * 4];
    let mut mask = vec![0u8; mask_width * mask_height];
    let mut matte = Matte::new(if std::env::var_os("FINE").is_some() {
        Model::Fine
    } else {
        Model::Rough
    });
    let (mut count, mut spent) = (0u32, Duration::ZERO);
    while frames.read_exact(&mut frame).is_ok() && masks.read_exact(&mut mask).is_ok() {
        let started = Instant::now();
        let mask = Mask {
            data: &mask,
            width: mask_width,
            height: mask_height,
            stride: mask_width,
            region: Region::whole(width, height),
        };
        let at = Duration::from_millis(u64::from(count) * 1000 / 30);
        assert!(matte.composite(
            &mut frame,
            width,
            height,
            width * 4,
            Order::Rgba,
            mask,
            backdrop,
            at
        ));
        spent += started.elapsed();
        count += 1;
        out.write_all(&frame)?;
    }
    println!(
        "{count} frames, {:?} a frame, screen {}",
        spent / count.max(1),
        matte.screen_found()
    );
    Ok(())
}
