//! The matte for a web view: one stage of buffers that JavaScript fills and
//! reads through the module's memory. See `desktop/src/lib/cameraMatte.ts`.

use clipy_camera_matte::{Backdrop, Focus, Mask, Matte, Order, Region};
use std::time::Duration;

#[derive(Default)]
pub struct Stage {
    matte: Matte,
    focus: Focus,
    frame: Vec<u8>,
    width: usize,
    height: usize,
    mask: Vec<u8>,
    mask_width: usize,
    region: [u32; 4],
}

#[no_mangle]
pub extern "C" fn stage_new() -> *mut Stage {
    Box::into_raw(Box::default())
}

/// # Safety
/// `stage` came from [`stage_new`] and is not used again.
#[no_mangle]
pub unsafe extern "C" fn stage_free(stage: *mut Stage) {
    drop(Box::from_raw(stage));
}

/// Sets the frame's and the mask's size. Buffer addresses change with it.
///
/// # Safety
/// `stage` came from [`stage_new`]. The same goes for every function below.
#[no_mangle]
pub unsafe extern "C" fn stage_resize(
    stage: *mut Stage,
    width: usize,
    height: usize,
    mask_width: usize,
    mask_height: usize,
) {
    let stage = &mut *stage;
    (stage.width, stage.height, stage.mask_width) = (width, height, mask_width);
    stage.frame.resize(width * height * 4, 0);
    stage.mask.resize(mask_width * mask_height, 0);
}

/// The frame's RGBA pixels, replaced by the result.
#[no_mangle]
pub unsafe extern "C" fn stage_frame(stage: *mut Stage) -> *mut u8 {
    (*stage).frame.as_mut_ptr()
}

/// The mask, one byte a pixel.
#[no_mangle]
pub unsafe extern "C" fn stage_mask(stage: *mut Stage) -> *mut u8 {
    (*stage).mask.as_mut_ptr()
}

/// Whether the mask of the whole frame is wanted before the next one.
#[no_mangle]
pub unsafe extern "C" fn stage_wants_survey(stage: *mut Stage) -> bool {
    (*stage).focus.wants_survey()
}

#[no_mangle]
pub unsafe extern "C" fn stage_survey(stage: *mut Stage) {
    let stage = &mut *stage;
    stage.focus.survey(&stage.mask, stage.mask_width);
}

/// The part of the frame to segment next: x, y, width and height.
#[no_mangle]
pub unsafe extern "C" fn stage_region(stage: *mut Stage) -> *const u32 {
    let stage = &mut *stage;
    let region = stage.focus.region(stage.width, stage.height);
    stage.region = [region.x, region.y, region.width, region.height].map(|value| value as u32);
    stage.region.as_ptr()
}

/// Composites the frame with the mask of the last [`stage_region`]. With
/// `blur` above zero the room is blurred by that share, otherwise it becomes
/// transparent, with straight alpha as `ImageData` has it.
#[no_mangle]
pub unsafe extern "C" fn stage_composite(stage: *mut Stage, blur: f32, at_ms: f64) -> bool {
    let stage = &mut *stage;
    let [x, y, width, height] = stage.region.map(|value| value as usize);
    let mask = Mask {
        data: &stage.mask,
        width: stage.mask_width,
        height: stage.mask.len().checked_div(stage.mask_width).unwrap_or(0),
        stride: stage.mask_width,
        region: Region {
            x,
            y,
            width,
            height,
        },
    };
    let backdrop = if blur > 0.0 {
        Backdrop::Blur(blur)
    } else {
        Backdrop::Clear
    };
    let done = stage.matte.composite(
        &mut stage.frame,
        stage.width,
        stage.height,
        stage.width * 4,
        Order::Rgba,
        mask,
        backdrop,
        Duration::from_micros((at_ms.max(0.0) * 1000.0) as u64),
    );
    stage.focus.follow(&stage.mask, stage.mask_width);
    for pixel in stage.frame.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha > 0 && alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = (u32::from(*channel) * 255 / alpha).min(255) as u8;
            }
        }
    }
    done
}
