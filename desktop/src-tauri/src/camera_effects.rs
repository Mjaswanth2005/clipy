use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Background {
    #[default]
    Original,
    Blur,
    Remove,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Canvas {
    #[default]
    Transparent,
    Ink,
    Cream,
    Sunset,
    Aurora,
    Dunes,
    Studio,
    Custom,
    /// A flat colour from `CameraEffects::canvas_rgb`.
    Solid,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Frame {
    #[default]
    None,
    Coral,
    White,
    Amber,
    Geometric,
    Confetti,
    Botanical,
    /// A plain band in `CameraEffects::frame_rgb`. Last, because
    /// `camera_effects.m` goes by the number.
    Solid,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CameraEffects {
    pub background: Background,
    pub canvas: Canvas,
    pub frame: Frame,
    /// Only read when `canvas` is `Solid`. Defaults so settings written
    /// before the colour mats still load.
    #[serde(default)]
    pub canvas_rgb: [u8; 3],
    /// Only read when `frame` is `Solid`. Left out of the file while unset: a
    /// Clipy from before it refuses a field it does not know, and would lose
    /// the background of someone who goes back a version.
    #[serde(default, skip_serializing_if = "is_unset")]
    pub frame_rgb: [u8; 3],
}

fn is_unset(rgb: &[u8; 3]) -> bool {
    *rgb == [0; 3]
}

impl CameraEffects {
    /// Drops the colour of a frame that is no longer in use, so it does not
    /// stay in the file.
    fn tidy(mut self) -> Self {
        if self.frame != Frame::Solid {
            self.frame_rgb = [0; 3];
        }
        self
    }
}

pub(crate) struct BackgroundPixels {
    pub(crate) data: Vec<u8>,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

static CUSTOM: OnceLock<parking_lot::Mutex<Option<Arc<BackgroundPixels>>>> = OnceLock::new();
static BUILT_INS: OnceLock<Result<Vec<Arc<BackgroundPixels>>, String>> = OnceLock::new();

fn decode_background(bytes: &[u8]) -> Result<BackgroundPixels, String> {
    if bytes.len() > 8 * 1024 * 1024 {
        return Err("Choose a PNG or JPEG smaller than 8 MB.".into());
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    ) {
        return Err("Choose a PNG or JPEG image.".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let mut image = reader
        .decode()
        .map_err(|_| "Image could not be decoded. Maximum size is 4096 × 4096.".to_string())?
        .resize(1920, 1080, image::imageops::FilterType::Triangle)
        .to_rgba8();
    for pixel in image.pixels_mut() {
        let alpha = pixel[3] as u32;
        for (channel, base) in [10u32, 13, 22].into_iter().enumerate() {
            pixel[channel] = ((pixel[channel] as u32 * alpha + base * (255 - alpha)) / 255) as u8;
        }
        pixel[3] = 255;
    }
    let (width, height) = image.dimensions();
    Ok(BackgroundPixels {
        data: image.into_raw(),
        width: width as usize,
        height: height as usize,
    })
}

fn background_pixels(canvas: Canvas) -> Result<Option<Arc<BackgroundPixels>>, String> {
    if canvas == Canvas::Custom {
        return CUSTOM
            .get_or_init(|| parking_lot::Mutex::new(None))
            .lock()
            .clone()
            .map(Some)
            .ok_or_else(|| {
                "Your custom background is unavailable. Upload an image or choose a background."
                    .into()
            });
    }
    let index = match canvas {
        Canvas::Aurora => 0,
        Canvas::Dunes => 1,
        Canvas::Studio => 2,
        _ => return Ok(None),
    };
    let images = BUILT_INS.get_or_init(|| {
        [
            include_bytes!("../../src/assets/backgrounds/aurora.png").as_slice(),
            include_bytes!("../../src/assets/backgrounds/dunes.png").as_slice(),
            include_bytes!("../../src/assets/backgrounds/studio.png").as_slice(),
        ]
        .iter()
        .map(|bytes| decode_background(bytes).map(Arc::new))
        .collect::<Result<Vec<_>, _>>()
    });
    images
        .as_ref()
        .map(|images| Some(images[index].clone()))
        .map_err(Clone::clone)
}

/// Background blur strength: a Gaussian's sigma as a share of the frame's
/// longest side.
#[cfg(target_os = "macos")]
pub(crate) const BLUR_SHARE: f32 = 0.075;
#[cfg(target_os = "windows")]
pub(crate) const BLUR_SHARE: f32 = 0.035;

#[cfg(any(target_os = "macos", target_os = "windows", test))]
const INK: [u8; 3] = [10, 13, 22];
#[cfg(any(target_os = "macos", target_os = "windows", test))]
const CREAM: [u8; 3] = [250, 246, 240];
#[cfg(any(target_os = "macos", target_os = "windows", test))]
const SUNSET_FROM: [u8; 3] = [255, 77, 41];
#[cfg(any(target_os = "macos", target_os = "windows", test))]
const SUNSET_TO: [u8; 3] = [255, 176, 33];

/// What goes behind the cut-out person, painted once for a size and kept
/// until the choice changes.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
#[derive(Default)]
pub(crate) struct CanvasCache {
    key: Option<(Canvas, [u8; 3], usize, usize)>,
    /// The image painted, to notice a new upload.
    image: Option<Arc<BackgroundPixels>>,
    pixels: Vec<u8>,
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
impl CanvasCache {
    /// `width` × `height` opaque pixels, in RGBA or, with `bgra`, in BGRA
    /// order. A transparent canvas is painted as ink, for a video that has
    /// nothing to show through.
    pub(crate) fn pixels(
        &mut self,
        effects: &CameraEffects,
        (width, height): (usize, usize),
        bgra: bool,
    ) -> Result<&[u8], String> {
        let image = background_pixels(effects.canvas)?;
        let same_image = match (&self.image, &image) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        let key = Some((effects.canvas, effects.canvas_rgb, width, height));
        if self.key != key || !same_image {
            self.pixels = paint_canvas(effects, image.as_deref(), width, height);
            if bgra {
                self.pixels.chunks_exact_mut(4).for_each(|pixel| pixel.swap(0, 2));
            }
            self.key = key;
            self.image = image;
        }
        Ok(&self.pixels)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn paint_canvas(effects: &CameraEffects, image: Option<&BackgroundPixels>, width: usize, height: usize) -> Vec<u8> {
    let flat = |[r, g, b]: [u8; 3]| [r, g, b, 255].repeat(width * height);
    match (effects.canvas, image) {
        (_, Some(image)) => cover(image, width, height),
        (Canvas::Cream, _) => flat(CREAM),
        (Canvas::Solid, _) => flat(effects.canvas_rgb),
        (Canvas::Sunset, _) => sunset(width, height),
        _ => flat(INK),
    }
}

/// From the bottom left corner to the top right one.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn sunset(width: usize, height: usize) -> Vec<u8> {
    let (w, h) = (width as f32, height as f32);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let up = h - y as f32 - 0.5;
        for x in 0..width {
            let t = (((x as f32 + 0.5) * w + up * h) / (w * w + h * h)).clamp(0.0, 1.0);
            let mix = |c: usize| {
                let (from, to) = (f32::from(SUNSET_FROM[c]), f32::from(SUNSET_TO[c]));
                (from + (to - from) * t).round() as u8
            };
            pixels.extend_from_slice(&[mix(0), mix(1), mix(2), 255]);
        }
    }
    pixels
}

/// Scales `image` to cover the frame and cuts off what hangs over, evenly.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn cover(image: &BackgroundPixels, width: usize, height: usize) -> Vec<u8> {
    let factor = (width as f64 / image.width as f64).max(height as f64 / image.height as f64);
    let side = |length: usize, least: usize| ((length as f64 * factor).round() as usize).max(least);
    let (scaled_width, scaled_height) = (side(image.width, width), side(image.height, height));
    let Some(source) = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(
        image.width as u32,
        image.height as u32,
        &image.data,
    ) else {
        return [INK[0], INK[1], INK[2], 255].repeat(width * height);
    };
    let scaled = image::imageops::resize(
        &source,
        scaled_width as u32,
        scaled_height as u32,
        image::imageops::FilterType::Triangle,
    );
    let (left, top) = ((scaled_width - width) / 2, (scaled_height - height) / 2);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for row in scaled.as_raw().chunks_exact(scaled_width * 4).skip(top).take(height) {
        pixels.extend_from_slice(&row[left * 4..(left + width) * 4]);
    }
    pixels
}

#[tauri::command]
pub fn import_camera_background(app: AppHandle, bytes: Vec<u8>) -> Result<(), String> {
    let pixels = decode_background(&bytes)?;
    let directory = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let temporary = directory.join("camera-background.tmp");
    // Re-encode pixels to discard EXIF/location and all original metadata.
    use image::ImageEncoder;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &pixels.data,
            pixels.width as u32,
            pixels.height as u32,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    let custom = CUSTOM.get_or_init(|| parking_lot::Mutex::new(None));
    let mut guard = custom.lock();
    std::fs::write(&temporary, png).map_err(|e| e.to_string())?;
    std::fs::rename(&temporary, directory.join("camera-background.png"))
        .map_err(|e| e.to_string())?;
    *guard = Some(Arc::new(pixels));
    Ok(())
}

/// Windows composites effects in the webcam webview, so it reads the stored
/// upload back instead of using the decoded pixels.
#[cfg(any(target_os = "windows", target_os = "linux"))]
#[tauri::command]
pub fn read_camera_background(app: AppHandle) -> Result<tauri::ipc::Response, String> {
    crate::capture::ensure_supported()?;
    let path = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("camera-background.png");
    std::fs::read(path).map(tauri::ipc::Response::new).map_err(|_| {
        "Your custom background is unavailable. Upload an image or choose a background.".into()
    })
}

type EffectsResult = Result<CameraEffects, String>;
static EFFECTS: OnceLock<parking_lot::Mutex<EffectsResult>> = OnceLock::new();

fn effects_state() -> &'static parking_lot::Mutex<EffectsResult> {
    EFFECTS.get_or_init(|| {
        parking_lot::Mutex::new(Err(
            "Camera settings have not loaded. Choose a background to continue.".into(),
        ))
    })
}

pub fn init(app: &AppHandle) -> Result<(), String> {
    let custom = app.path().app_data_dir().ok().and_then(|dir| {
        let path = dir.join("camera-background.png");
        if std::fs::metadata(&path).ok()?.len() > 8 * 1024 * 1024 {
            return None;
        }
        decode_background(&std::fs::read(path).ok()?)
            .ok()
            .map(Arc::new)
    });
    *CUSTOM.get_or_init(|| parking_lot::Mutex::new(None)).lock() = custom;
    let settings = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())
        .and_then(|directory| load_settings(&directory.join("camera-effects.json")));
    *effects_state().lock() = settings.clone();
    settings.map(|_| ())
}

fn load_settings(path: &std::path::Path) -> EffectsResult {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
            "Camera settings could not be read. Choose a background to reset them.".into()
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(CameraEffects::default()),
        Err(_) => {
            Err("Camera settings could not be opened. Choose a background to reset them.".into())
        }
    }
}

pub fn current() -> EffectsResult {
    effects_state().lock().clone()
}

/// Touch up and Auto lighting, applied by the processor to every
/// frame it handles: the bubble preview and camera-only recordings alike.
/// `touch_up` is 0 (off) to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub touch_up: f32,
    pub auto_lighting: bool,
}

impl Look {
    pub fn active(self) -> bool {
        self.touch_up > 0.0 || self.auto_lighting
    }
}

static LOOK: OnceLock<parking_lot::Mutex<Look>> = OnceLock::new();

fn look_state() -> &'static parking_lot::Mutex<Look> {
    LOOK.get_or_init(|| parking_lot::Mutex::new(Look::default()))
}

pub fn set_look(look: Look) {
    *look_state().lock() = Look {
        touch_up: look.touch_up.clamp(0.0, 1.0),
        ..look
    };
}

pub fn current_look() -> Look {
    *look_state().lock()
}

// The macOS processor meters a detected face, so it can use a tighter range
// than the whole-frame Windows implementation. Keep the non-macOS values in
// sync with `cameraLook.ts` until that path becomes face-aware too.
#[cfg(target_os = "macos")]
pub(crate) const AUTO_LIGHTING_TARGET_LUMA: f32 = 0.48;
#[cfg(not(target_os = "macos"))]
pub(crate) const AUTO_LIGHTING_TARGET_LUMA: f32 = 0.5;
#[cfg(target_os = "macos")]
const AUTO_LIGHTING_MIN_GAIN: f32 = 0.95;
#[cfg(not(target_os = "macos"))]
const AUTO_LIGHTING_MIN_GAIN: f32 = 0.85;
#[cfg(target_os = "macos")]
const AUTO_LIGHTING_MAX_GAIN: f32 = 1.35;
#[cfg(not(target_os = "macos"))]
const AUTO_LIGHTING_MAX_GAIN: f32 = 1.6;
const AUTO_LIGHTING_EASE: f32 = 0.15;
/// Frames between luminance probes; the gain eases toward each reading.
pub(crate) const AUTO_LIGHTING_PROBE_INTERVAL: u32 = 6;

/// The next eased exposure gain after measuring `luma` (0..1).
pub(crate) fn next_gain(current: f32, luma: f32) -> f32 {
    if !luma.is_finite() || luma <= 0.0 {
        return current;
    }
    let target =
        (AUTO_LIGHTING_TARGET_LUMA / luma).clamp(AUTO_LIGHTING_MIN_GAIN, AUTO_LIGHTING_MAX_GAIN);
    current + (target - current) * AUTO_LIGHTING_EASE
}

#[tauri::command]
pub fn get_camera_effects() -> EffectsResult {
    current()
}

#[tauri::command]
pub fn set_camera_effects(app: AppHandle, effects: CameraEffects) -> Result<(), String> {
    let effects = effects.tidy();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    if effects.background != Background::Original {
        return Err(crate::unsupported_on_this_platform(
            "Background replacement",
        ));
    }
    if effects.background == Background::Remove {
        background_pixels(effects.canvas)?;
    }
    let directory = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let mut settings = effects_state().lock();
    let bytes = serde_json::to_vec(&effects).map_err(|e| e.to_string())?;
    let temporary = directory.join("camera-effects.json.tmp");
    std::fs::write(&temporary, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&temporary, directory.join("camera-effects.json"))
        .map_err(|e| e.to_string())?;
    *settings = Ok(effects);
    app.emit("camera-effects-changed", effects)
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
extern "C" {
    fn clipy_camera_face_state_create() -> *mut std::ffi::c_void;
    fn clipy_camera_face_state_destroy(state: *mut std::ffi::c_void);
    fn clipy_camera_person_state_create() -> *mut std::ffi::c_void;
    fn clipy_camera_person_state_destroy(state: *mut std::ffi::c_void);
    fn clipy_camera_person_mask(
        person_state: *mut std::ffi::c_void,
        input: *const u8,
        width: usize,
        height: usize,
        stride: usize,
        restart: bool,
        mask_width: *mut usize,
        mask_height: *mut usize,
    ) -> *const u8;
    fn clipy_camera_effect(
        face_state: *mut std::ffi::c_void,
        camera: *const u8,
        input: *const u8,
        width: usize,
        height: usize,
        stride: usize,
        output: *mut u8,
        output_stride: usize,
        frame: i32,
        frame_color: *const u8,
        opaque: bool,
        touch_up: f32,
        exposure_gain: f32,
        luma_out: *mut f32,
    ) -> i32;
}

/// Longest side of the copy Vision looks at.
#[cfg(target_os = "macos")]
const SEGMENTATION_MAX_SIDE: u32 = 640;
/// After a longer gap Vision's own memory of the person starts afresh.
#[cfg(target_os = "macos")]
const SEGMENTATION_RESTART: std::time::Duration = std::time::Duration::from_millis(250);

#[cfg(target_os = "macos")]
const EFFECT_UNAVAILABLE: &str =
    "Camera background effect is unavailable. Choose Original to continue.";

/// Finds the person with Apple Vision and puts them over the background.
#[cfg(target_os = "macos")]
struct Cutout {
    person_state: *mut std::ffi::c_void,
    /// Shrinks the frame for Vision. Averaged, not sampled: skipped pixels
    /// make the mask shimmer along hair and stripes.
    shrink: Option<ffmpeg::software::scaling::Context>,
    matte: clipy_camera_matte::Matte,
    canvas: CanvasCache,
    started: std::time::Instant,
    last: Option<std::time::Instant>,
}

#[cfg(target_os = "macos")]
impl Default for Cutout {
    fn default() -> Self {
        Self {
            // Retained until Drop, like the face state.
            person_state: unsafe { clipy_camera_person_state_create() },
            shrink: None,
            matte: clipy_camera_matte::Matte::new(clipy_camera_matte::Model::Fine),
            canvas: CanvasCache::default(),
            started: std::time::Instant::now(),
            last: None,
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for Cutout {
    fn drop(&mut self) {
        // No call is running and none keeps this pointer.
        unsafe { clipy_camera_person_state_destroy(self.person_state) };
    }
}

#[cfg(target_os = "macos")]
impl Cutout {
    /// Replaces the background of an RGBA `frame` in place.
    fn apply(
        &mut self,
        frame: &mut ffmpeg::frame::Video,
        effects: &CameraEffects,
        opaque: bool,
    ) -> Result<(), String> {
        use clipy_camera_matte::{Backdrop, Mask, Order, Region};
        use ffmpeg::{format::Pixel, frame::Video, software::scaling};
        let (width, height) = (frame.width(), frame.height());
        let longest = width.max(height).max(1);
        let target = longest.min(SEGMENTATION_MAX_SIDE);
        let side = |length: u32| (length * target / longest).max(2);
        let mut resized = false;
        if !self.shrink.as_ref().is_some_and(|shrink| {
            shrink.input().width == width && shrink.input().height == height
        }) {
            resized = true;
            self.shrink = Some(
                scaling::Context::get(
                    Pixel::RGBA,
                    width,
                    height,
                    Pixel::RGBA,
                    side(width),
                    side(height),
                    scaling::flag::Flags::AREA,
                )
                .map_err(|e| e.to_string())?,
            );
        }
        let mut small = Video::new(Pixel::RGBA, side(width), side(height));
        self.shrink
            .as_mut()
            .ok_or("Camera effect converter is unavailable")?
            .run(frame, &mut small)
            .map_err(|e| e.to_string())?;

        let now = std::time::Instant::now();
        let paused = self.last.is_none_or(|last| now.duration_since(last) > SEGMENTATION_RESTART);
        self.last = Some(now);
        let (mut mask_width, mut mask_height) = (0usize, 0usize);
        // `small` owns its rows at the stride given. The mask belongs to the
        // person state and stays until its next call, which needs `&mut self`.
        let mask = unsafe {
            let data = clipy_camera_person_mask(
                self.person_state,
                small.data(0).as_ptr(),
                small.width() as usize,
                small.height() as usize,
                small.stride(0),
                resized || paused,
                &mut mask_width,
                &mut mask_height,
            );
            if data.is_null() {
                return Err(EFFECT_UNAVAILABLE.into());
            }
            std::slice::from_raw_parts(data, mask_width * mask_height)
        };
        let mask = Mask {
            data: mask,
            width: mask_width,
            height: mask_height,
            stride: mask_width,
            region: Region::whole(width as usize, height as usize),
        };
        let (width, height) = (width as usize, height as usize);
        let backdrop = match (effects.background, effects.canvas) {
            (Background::Blur, _) => Backdrop::Blur(BLUR_SHARE),
            (_, Canvas::Transparent) if !opaque => Backdrop::Clear,
            _ => Backdrop::Image(self.canvas.pixels(effects, (width, height), false)?),
        };
        let stride = frame.stride(0);
        let at = now.duration_since(self.started);
        if self.matte.composite(frame.data_mut(0), width, height, stride, Order::Rgba, mask, backdrop, at) {
            Ok(())
        } else {
            Err(EFFECT_UNAVAILABLE.into())
        }
    }
}

#[cfg(target_os = "macos")]
pub struct Processor {
    face_state: *mut std::ffi::c_void,
    /// Made with the first frame that needs its background replaced.
    cutout: Option<Cutout>,
    converter: Option<ffmpeg::software::scaling::Context>,
    /// RGBA back to the input format, for a preview frame that only needed
    /// the look: it keeps the JPEG path instead of the far dearer PNG one.
    back_converter: Option<ffmpeg::software::scaling::Context>,
    /// Eased auto-lighting gain, per processor so preview and recording
    /// each settle on their own frames.
    gain: f32,
    frame: u32,
}

#[cfg(target_os = "macos")]
impl Default for Processor {
    fn default() -> Self {
        Self {
            // Each processor owns one retained native cache, released by Drop.
            face_state: unsafe { clipy_camera_face_state_create() },
            cutout: None,
            converter: None,
            back_converter: None,
            gain: 1.0,
            frame: 0,
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for Processor {
    fn drop(&mut self) {
        // The synchronous processing call never retains this owned pointer.
        unsafe { clipy_camera_face_state_destroy(self.face_state) };
    }
}

#[cfg(target_os = "macos")]
impl Processor {
    pub fn process(
        &mut self,
        input: ffmpeg::frame::Video,
        opaque: bool,
    ) -> Result<ffmpeg::frame::Video, String> {
        self.process_with_settings(input, opaque, current())
    }

    fn process_with_settings(
        &mut self,
        input: ffmpeg::frame::Video,
        opaque: bool,
        settings: EffectsResult,
    ) -> Result<ffmpeg::frame::Video, String> {
        use ffmpeg::{format::Pixel, frame::Video, software::scaling};
        let settings = settings?;
        let look = current_look();
        if settings.background == Background::Original {
            // Frees the model, and forgets a room that may change meanwhile.
            self.cutout = None;
        }
        if settings.background == Background::Original
            && (!opaque || settings.frame == Frame::None)
            && !look.active()
        {
            return Ok(input);
        }
        if !look.auto_lighting {
            self.gain = 1.0;
        }
        let measure = look.auto_lighting && self.frame % AUTO_LIGHTING_PROBE_INTERVAL == 0;
        self.frame = self.frame.wrapping_add(1);
        let mut luma: f32 = -1.0;
        let (width, height) = (input.width(), input.height());
        if !self.converter.as_ref().is_some_and(|converter| {
            converter.input().format == input.format()
                && converter.input().width == width
                && converter.input().height == height
        }) {
            self.converter = Some(
                scaling::Context::get(
                    input.format(),
                    width,
                    height,
                    Pixel::RGBA,
                    width,
                    height,
                    scaling::flag::Flags::FAST_BILINEAR,
                )
                .map_err(|e| e.to_string())?,
            );
        }
        let mut rgba = Video::new(Pixel::RGBA, width, height);
        self.converter
            .as_mut()
            .ok_or("Camera effect converter is unavailable")?
            .run(&input, &mut rgba)
            .map_err(|e| e.to_string())?;
        let framed = opaque && settings.frame != Frame::None;
        // Metering needs the frame as captured, beside the one cut out.
        let mut cut = None;
        if settings.background != Background::Original {
            let mut frame = if look.active() { rgba.clone() } else { std::mem::replace(&mut rgba, Video::empty()) };
            self.cutout
                .get_or_insert_with(Cutout::default)
                .apply(&mut frame, &settings, opaque)?;
            cut = Some(frame);
        }
        let mut output = match cut {
            // Nothing left to do natively.
            Some(frame) if !look.active() && !framed => frame,
            cut => {
                let source = cut.as_ref().unwrap_or(&rgba);
                // Without a look nothing is metered, so any frame will do.
                let camera = if look.active() { &rgba } else { source };
                let mut output = Video::new(Pixel::RGBA, width, height);
                let output_stride = output.stride(0);
                // All buffers own width × height RGBA pixels, the two inputs at the same FFmpeg-provided stride; the native call is synchronous and retains no pointer.
                let status = unsafe {
                    clipy_camera_effect(
                        self.face_state,
                        camera.data(0).as_ptr(),
                        source.data(0).as_ptr(),
                        width as usize,
                        height as usize,
                        source.stride(0),
                        output.data_mut(0).as_mut_ptr(),
                        output_stride,
                        settings.frame as i32,
                        settings.frame_rgb.as_ptr(),
                        opaque,
                        look.touch_up,
                        self.gain,
                        if measure { &mut luma } else { std::ptr::null_mut() },
                    )
                };
                if status != 0 {
                    return Err(EFFECT_UNAVAILABLE.into());
                }
                output
            }
        };
        if measure {
            self.gain = next_gain(self.gain, luma);
        }
        if !opaque && settings.background == Background::Original {
            // Only the look was applied, so there is no alpha to carry: hand
            // the frame back in its own format and the JPEG encoder keeps it.
            if !self.back_converter.as_ref().is_some_and(|converter| {
                converter.output().format == input.format()
                    && converter.output().width == width
                    && converter.output().height == height
            }) {
                self.back_converter = Some(
                    scaling::Context::get(
                        Pixel::RGBA,
                        width,
                        height,
                        input.format(),
                        width,
                        height,
                        scaling::flag::Flags::FAST_BILINEAR,
                    )
                    .map_err(|e| e.to_string())?,
                );
            }
            let mut back = Video::new(input.format(), width, height);
            self.back_converter
                .as_mut()
                .ok_or("Camera look converter is unavailable")?
                .run(&output, &mut back)
                .map_err(|e| e.to_string())?;
            back.set_color_range(input.color_range());
            back.set_pts(input.pts());
            return Ok(back);
        }
        if opaque {
            for pixel in output.data_mut(0).chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            output.set_format(Pixel::BGRA);
        }
        output.set_pts(input.pts());
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gallery_assets_decode_and_custom_input_is_bounded() {
        for canvas in [Canvas::Aurora, Canvas::Dunes, Canvas::Studio] {
            let image = background_pixels(canvas).unwrap().unwrap();
            assert!(image.width > 0 && image.width <= 1920 && image.height <= 1080);
            assert_eq!(image.data.len(), image.width * image.height * 4);
        }
        assert!(decode_background(b"not an image").is_err());
        assert!(decode_background(&vec![0; 8 * 1024 * 1024 + 1]).is_err());
        use image::ImageEncoder;
        let mut oversized = Vec::new();
        image::codecs::png::PngEncoder::new(&mut oversized)
            .write_image(
                &vec![255; 4097 * 4],
                4097,
                1,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        assert!(decode_background(&oversized).is_err());
        let mut transparent = Vec::new();
        image::codecs::png::PngEncoder::new(&mut transparent)
            .write_image(&[255, 0, 0, 0], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        assert_eq!(
            &decode_background(&transparent).unwrap().data[..4],
            &[10, 13, 22, 255]
        );
    }

    #[test]
    fn canvases_are_painted_for_the_frame_and_kept() {
        let mut cache = CanvasCache::default();
        let mut paint = |canvas: Canvas, size: (usize, usize), bgra: bool| {
            let effects = CameraEffects {
                canvas,
                canvas_rgb: [1, 2, 3],
                ..CameraEffects::default()
            };
            cache.pixels(&effects, size, bgra).unwrap().to_vec()
        };
        // A video has nothing to show through a clear canvas.
        assert_eq!(paint(Canvas::Transparent, (8, 4), false)[..4], [10, 13, 22, 255]);
        assert_eq!(paint(Canvas::Cream, (8, 4), false)[..4], [250, 246, 240, 255]);
        assert_eq!(paint(Canvas::Solid, (8, 4), true)[..4], [3, 2, 1, 255]);
        let sunset = paint(Canvas::Sunset, (64, 36), false);
        assert_eq!(sunset.len(), 64 * 36 * 4);
        let bottom_left = &sunset[35 * 64 * 4..][..4];
        assert!(bottom_left[1] < 80 && sunset[63 * 4 + 1] > 170, "coral at the bottom left, amber at the top right");
        for size in [(320, 180), (90, 160)] {
            assert_eq!(paint(Canvas::Studio, size, false).len(), size.0 * size.1 * 4);
        }
    }

    #[test]
    fn a_cover_image_fills_the_frame_from_its_middle() {
        // Three columns, red, green and blue, into a frame as wide as one.
        let image = BackgroundPixels {
            data: [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]].concat().repeat(3),
            width: 3,
            height: 3,
        };
        let pixels = cover(&image, 10, 30);
        assert_eq!(pixels.len(), 10 * 30 * 4);
        let middle = &pixels[(15 * 10 + 5) * 4..][..3];
        assert!(middle[1] > 200 && middle[0] < 60 && middle[2] < 60, "{middle:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_custom_frame_is_a_plain_band_in_its_own_colour() {
        let mut input = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, 320, 240);
        input.data_mut(0).fill(255);
        let effects = CameraEffects {
            frame: Frame::Solid,
            frame_rgb: [18, 52, 86],
            ..CameraEffects::default()
        };
        let output = Processor::default().process_with_settings(input, true, Ok(effects)).unwrap();
        // Camera-only frames leave as BGRA; the band is max(3, 240 / 80) wide.
        assert_eq!(&output.data(0)[..4], &[86, 52, 18, 255]);
        let inside = output.stride(0) * 3 + 3 * 4;
        assert_eq!(&output.data(0)[inside..inside + 4], &[255, 255, 255, 255]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn decorative_frames_are_baked_for_camera_only_and_deferred_until_bubble_crop() {
        for opaque in [false, true] {
            for frame in [Frame::Geometric, Frame::Confetti, Frame::Botanical] {
                let mut input = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, 100, 100);
                input.data_mut(0).fill(255);
                let output = Processor::default()
                    .process_with_settings(
                        input,
                        opaque,
                        Ok(CameraEffects {
                            frame,
                            ..CameraEffects::default()
                        }),
                    )
                    .unwrap();
                if opaque {
                    assert_ne!(&output.data(0)[..3], &[255, 255, 255]);
                } else {
                    assert_eq!(&output.data(0)[..3], &[255, 255, 255]);
                }
                assert_eq!(output.data(0)[3], 255);
                let center = output.stride(0) * 50 + 50 * 4;
                assert_eq!(&output.data(0)[center..center + 4], &[255, 255, 255, 255]);
            }
        }
    }

    #[test]
    fn new_settings_default_to_original_but_stored_settings_require_all_fields() {
        assert!(serde_json::from_str::<CameraEffects>("{}").is_err());
        assert_eq!(CameraEffects::default().background, Background::Original);
        assert_eq!(CameraEffects::default().frame, Frame::None);
    }

    #[test]
    fn camera_effects_round_trip_and_reject_unknown_native_modes() {
        let settings = CameraEffects {
            background: Background::Remove,
            canvas: Canvas::Sunset,
            frame: Frame::Coral,
            canvas_rgb: [0, 0, 0],
            frame_rgb: [0, 0, 0],
        };
        // Black included, which is also what an unset colour reads as.
        for (frame, frame_rgb) in [(Frame::Coral, [0; 3]), (Frame::Solid, [0; 3]), (Frame::Solid, [18, 52, 86])] {
            let settings = CameraEffects { frame, frame_rgb, ..settings };
            assert_eq!(
                serde_json::from_slice::<CameraEffects>(&serde_json::to_vec(&settings).unwrap())
                    .unwrap(),
                settings
            );
        }
        // Without a custom frame the file is one an earlier Clipy can read,
        // also after one was in use.
        let left = CameraEffects { frame: Frame::Coral, frame_rgb: [18, 52, 86], ..settings };
        assert!(!serde_json::to_string(&left.tidy()).unwrap().contains("frameRgb"));
        let kept = CameraEffects { frame: Frame::Solid, ..left };
        assert_eq!(kept.tidy(), kept);
        assert!(serde_json::from_str::<CameraEffects>(r#"{"background":"unknown"}"#).is_err());
        assert!(serde_json::from_str::<CameraEffects>(r#"{"frame":"unknown"}"#).is_err());
    }

    #[test]
    fn missing_settings_allow_first_launch_but_malformed_or_unreadable_settings_fail_closed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("camera-effects.json");
        assert_eq!(load_settings(&path).unwrap(), CameraEffects::default());
        for content in [
            r#"{"background":"blur""#,
            "{}",
            r#"{"background":"original","canvas":"transparent","frame":"none","unexpected":true}"#,
        ] {
            std::fs::write(&path, content).unwrap();
            let settings = load_settings(&path);
            assert!(settings.is_err());
            #[cfg(target_os = "macos")]
            for opaque in [false, true] {
                let frame = ffmpeg::frame::Video::empty();
                assert!(Processor::default()
                    .process_with_settings(frame, opaque, settings.clone())
                    .is_err());
            }
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(load_settings(&path).is_err());
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(
            &path,
            serde_json::to_vec(&CameraEffects::default()).unwrap(),
        )
        .unwrap();
        let settings = load_settings(&path);
        assert_eq!(settings, Ok(CameraEffects::default()));
        #[cfg(target_os = "macos")]
        assert!(Processor::default()
            .process_with_settings(ffmpeg::frame::Video::empty(), false, settings)
            .is_ok());
    }

    #[test]
    fn exposure_eases_toward_a_bounded_target_and_ignores_bad_readings() {
        use super::next_gain;
        #[cfg(target_os = "macos")]
        {
            assert!((next_gain(1.0, 0.25) - 1.0525).abs() < 1e-6);
            assert!((next_gain(1.0, 0.9) - (1.0 + (0.95 - 1.0) * 0.15)).abs() < 1e-6);
            assert_eq!(next_gain(1.0, 0.48), 1.0);
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!((next_gain(1.0, 0.25) - 1.09).abs() < 1e-6);
            assert!((next_gain(1.0, 0.9) - (1.0 + (0.85 - 1.0) * 0.15)).abs() < 1e-6);
            assert_eq!(next_gain(1.0, 0.5), 1.0);
        }
        assert_eq!(next_gain(1.2, 0.0), 1.2);
        assert_eq!(next_gain(1.2, f32::NAN), 1.2);
    }

    #[test]
    fn a_look_is_active_only_with_touch_up_or_auto_lighting() {
        use super::Look;
        assert!(!Look::default().active());
        assert!(Look { touch_up: 0.3, auto_lighting: false }.active());
        assert!(Look { touch_up: 0.0, auto_lighting: true }.active());
    }
}
