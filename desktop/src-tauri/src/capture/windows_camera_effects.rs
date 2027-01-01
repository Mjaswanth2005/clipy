//! Camera effects for Windows camera-only recordings: backgrounds, the
//! decorative frame, Touch up and Auto lighting.
//!
//! macOS applies these natively in `camera_effects.m`. On Windows the bubble
//! applies them in its webview, but a camera-only recording never goes
//! through the bubble, so the recorder runs the same MediaPipe selfie model
//! itself through Windows ML (part of Windows 10 and 11, no runtime to ship).
//!
//! The model's mask goes to `clipy-camera-matte`, which cuts the person out
//! and puts them over the background; that crate is always built with
//! optimisations. The soft-focus Touch up and the exposure gain are an FFmpeg
//! filter graph, so the frame budget holds in a dev build too. The decorative
//! frame touches only the border pixels and is painted here, as
//! `camera_effects.m` does.

#![cfg(target_os = "windows")]

use std::collections::VecDeque;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use clipy_camera_matte::{Backdrop, Focus, Mask, Matte, Order, Region};
use ffmpeg::{filter, format::Pixel, frame, software::scaling};
use windows::core::{Interface, HSTRING};
use windows::AI::MachineLearning::{
    LearningModel, LearningModelBinding, LearningModelDevice, LearningModelDeviceKind,
    LearningModelSession, TensorFeatureDescriptor, TensorFloat,
};

use super::windows::VideoFrame;
use crate::camera_effects::{
    next_gain, Background, CameraEffects, Canvas, CanvasCache, Frame, Look,
    AUTO_LIGHTING_PROBE_INTERVAL, AUTO_LIGHTING_TARGET_LUMA, BLUR_SHARE,
};

/// The model file inside the bundled `segmentation` resources.
pub const MODEL_FILE: &str = "selfie_segmenter.onnx";

/// Auto lighting adds this contrast with the exposure, as `camera_effects.m`
/// and the bubble's `cameraLook.ts` do.
const AUTO_LIGHTING_CONTRAST: f32 = 1.05;
/// Below this, the gain is close enough to 1 that macOS applies nothing.
const AUTO_LIGHTING_DEAD_BAND: f32 = 0.01;
/// The `colorlevels` instance that applies the exposure gain, addressed by
/// name so the gain can change while the graph runs.
const LIGHT_FILTER: &str = "colorlevels@light";
/// A camera frame ready for the encoder, with the time it was captured.
pub type Composited = (Vec<u8>, Instant);

/// Everything the pipeline applies to a frame: the background and frame from
/// the effects settings, plus the look (Touch up and Auto lighting).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameSettings {
    pub effects: CameraEffects,
    pub look: Look,
}

impl FrameSettings {
    fn needs_mask(&self) -> bool {
        self.effects.background != Background::Original
    }
}

/// Which settings apply, read as each frame enters the pipeline. `None`
/// means no settings are loaded and the frame is recorded as captured.
pub type SettingsSource = Box<dyn Fn() -> Option<FrameSettings> + Send>;
/// Receives finished frames in capture order; returns `false` once nothing
/// is listening any more.
pub type FrameSink = Box<dyn FnMut(VideoFrame) -> bool + Send>;
pub type ErrorSink = Box<dyn Fn(String) + Send>;

/// Frames waiting at each stage. Deeper only adds delay: a frame that cannot
/// be taken is dropped at the camera, not queued.
const PIPELINE_DEPTH: usize = 2;

/// Camera effects as two stages on their own threads: segmentation, then
/// compositing.
///
/// Each frame travels with the mask computed from that same frame, so the
/// cut-out always matches the picture, even while moving; the frame keeps its
/// capture time, so the delay this adds never shifts it against the audio.
/// Frames with no effect take the same path, which keeps them in order.
pub struct EffectsPipeline {
    input: Option<std_mpsc::SyncSender<VideoFrame>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl EffectsPipeline {
    pub fn start(
        model_path: PathBuf,
        settings: SettingsSource,
        sink: FrameSink,
        errors: ErrorSink,
    ) -> Result<Self, String> {
        let (input, frames) = std_mpsc::sync_channel::<VideoFrame>(PIPELINE_DEPTH);
        let (segmented_tx, segmented) = std_mpsc::sync_channel::<Segmented>(PIPELINE_DEPTH);
        let segmentation = std::thread::Builder::new()
            .name("clipy-camera-segmentation".to_string())
            .spawn(move || segmentation_stage(&model_path, &settings, &frames, &segmented_tx))
            .map_err(|e| format!("segmentation thread: {e}"))?;
        let compositing = std::thread::Builder::new()
            .name("clipy-camera-compositing".to_string())
            .spawn(move || compositing_stage(&segmented, sink, errors))
            .map_err(|e| format!("compositing thread: {e}"))?;
        Ok(Self {
            input: Some(input),
            threads: vec![segmentation, compositing],
        })
    }

    /// Queues a frame; `false` when the pipeline is full and it was dropped.
    pub fn push(&self, frame: VideoFrame) -> bool {
        self.input
            .as_ref()
            .is_some_and(|input| input.try_send(frame).is_ok())
    }

    /// Lets queued frames finish, then stops both stages.
    pub fn finish(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        // Closing the input ends the first stage, which closes the second.
        self.input = None;
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for EffectsPipeline {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The model's mask of the part of a frame the person is in.
struct MaskFrame {
    data: Vec<u8>,
    width: usize,
    height: usize,
    region: Region,
}

struct Segmented {
    frame: VideoFrame,
    settings: Option<FrameSettings>,
    /// Present when the background needs the person cut out.
    mask: Option<Result<MaskFrame, String>>,
}

fn segmentation_stage(
    model_path: &Path,
    settings: &SettingsSource,
    frames: &std_mpsc::Receiver<VideoFrame>,
    out: &std_mpsc::SyncSender<Segmented>,
) {
    // Windows ML objects live on this thread, inside its COM scope. Loaded on
    // first use and kept, since the model takes a moment to warm up.
    let com = super::windows_camera::ComScope::enter();
    let mut segmenter: Option<Result<Segmenter, String>> = None;
    let mut focus = Focus::default();
    while let Ok(frame) = frames.recv() {
        let settings = settings();
        let mask = settings
            .filter(FrameSettings::needs_mask)
            .map(|_| {
                let segmenter = segmenter.get_or_insert_with(|| match &com {
                    Ok(_) => Segmenter::load(model_path),
                    Err(err) => Err(err.clone()),
                });
                mask_for(segmenter, &mut focus, &frame)
            });
        if out.send(Segmented { frame, settings, mask }).is_err() {
            break;
        }
    }
}

fn mask_for(
    segmenter: &mut Result<Segmenter, String>,
    focus: &mut Focus,
    frame: &VideoFrame,
) -> Result<MaskFrame, String> {
    let segmenter = segmenter.as_mut().map_err(|err| err.clone())?;
    let (width, height) = segmenter.size;
    let (frame_width, frame_height) = (frame.width as usize, frame.height as usize);
    if focus.wants_survey() {
        let whole = Region::whole(frame_width, frame_height);
        focus.survey(&segmenter.segment(&frame.bgra, frame_width, whole)?, width);
    }
    let region = focus.region(frame_width, frame_height);
    let data = segmenter.segment(&frame.bgra, frame_width, region)?;
    focus.follow(&data, width);
    Ok(MaskFrame { data, width, height, region })
}

/// The cut-out of one recording and the background behind it.
struct Cutout {
    matte: Matte,
    canvas: CanvasCache,
    started: Instant,
}

impl Cutout {
    fn new() -> Self {
        Self {
            matte: Matte::default(),
            canvas: CanvasCache::default(),
            started: Instant::now(),
        }
    }

    /// Replaces the background of `frame` in place.
    fn apply(&mut self, frame: &mut VideoFrame, mask: &MaskFrame, effects: &CameraEffects) -> Result<(), String> {
        let (width, height) = (frame.width as usize, frame.height as usize);
        let mask = Mask {
            data: &mask.data,
            width: mask.width,
            height: mask.height,
            stride: mask.width,
            region: mask.region,
        };
        let backdrop = match effects.background {
            Background::Blur => Backdrop::Blur(BLUR_SHARE),
            _ => Backdrop::Image(self.canvas.pixels(effects, (width, height), true)?),
        };
        let at = frame.captured_at.saturating_duration_since(self.started);
        if self.matte.composite(&mut frame.bgra, width, height, width * 4, Order::Bgra, mask, backdrop, at) {
            Ok(())
        } else {
            Err("the camera frame does not match its size".to_string())
        }
    }
}

fn compositing_stage(
    segmented: &std_mpsc::Receiver<Segmented>,
    mut sink: FrameSink,
    errors: ErrorSink,
) {
    let mut compositor: Option<Compositor> = None;
    let mut cutout: Option<Cutout> = None;
    // Kept outside the compositor so a rebuilt graph (a changed background
    // or Touch up strength) carries the eased exposure on, without a flash.
    let mut lighting = Lighting::default();
    // The settings an error was last reported for, so each is reported once.
    let mut reported: Option<FrameSettings> = None;
    let mut listening = true;
    let mut deliver = |frame: VideoFrame| {
        if listening {
            listening = sink(frame);
        }
    };
    while let Ok(Segmented { mut frame, settings, mask }) = segmented.recv() {
        let Some(settings) = settings else {
            compositor = None;
            cutout = None;
            reported = None;
            deliver(frame);
            continue;
        };
        if !settings.look.auto_lighting {
            lighting = Lighting::default();
        }
        let decorative = &settings.effects;
        let cut = if settings.needs_mask() {
            mask.unwrap_or_else(|| Err("no mask for this frame".to_string()))
                .and_then(|mask| {
                    cutout
                        .get_or_insert_with(Cutout::new)
                        .apply(&mut frame, &mask, &settings.effects)
                })
        } else {
            cutout = None;
            Ok(())
        };
        if cut.is_ok() && !settings.look.active() {
            compositor = None;
            reported = None;
            draw_frame(&mut frame.bgra, frame.width, frame.height, decorative);
            deliver(frame);
            continue;
        }
        let composited = cut.and_then(|()| {
            let key = CompositeKey {
                width: frame.width,
                height: frame.height,
                touch_up: touch_up_level(settings.look),
                auto_lighting: settings.look.auto_lighting,
            };
            if compositor.as_ref().map(|compositor| compositor.key) != Some(key) {
                compositor = Some(Compositor::build(key)?);
            }
            compositor
                .as_mut()
                .ok_or_else(|| "compositor missing".to_string())?
                .push(&frame.bgra, frame.captured_at, &mut lighting)
        });
        match composited {
            Ok(done) => {
                reported = None;
                for (mut bgra, captured_at) in done {
                    draw_frame(&mut bgra, frame.width, frame.height, decorative);
                    deliver(VideoFrame {
                        bgra,
                        width: frame.width,
                        height: frame.height,
                        captured_at,
                    });
                }
            }
            // As on macOS, a failed effect drops the frame rather than
            // recording the background the user chose to hide.
            Err(err) => {
                compositor = None;
                if reported != Some(settings) {
                    reported = Some(settings);
                    tracing::warn!("camera effect failed: {err}");
                    errors(format!(
                        "Camera background effect is unavailable. Choose Original to continue. ({err})"
                    ));
                }
            }
        }
    }
}

/// Touch up strength as the whole-percent step the graph is built for, 0
/// when off. Quantised so the graph is not rebuilt on float noise.
fn touch_up_level(look: Look) -> u8 {
    (look.touch_up.clamp(0.0, 1.0) * 100.0).round() as u8
}

/// The bubble's Touch up (`cameraLook.ts`): the frame is mixed with a
/// downscaled copy of itself drawn back at partial opacity. Returns the
/// downscale factor and the opacity of the soft copy.
fn touch_up_blend(level: u8) -> (f64, f64) {
    let strength = f64::from(level) / 100.0;
    (3.0 + 5.0 * strength, 0.2 + 0.5 * strength)
}

/// Auto lighting: the eased exposure gain and how many frames it has seen.
struct Lighting {
    gain: f32,
    frames: u32,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            gain: 1.0,
            frames: 0,
        }
    }
}

/// `colorlevels` points for exposure `gain` with the auto-lighting contrast:
/// `(input black, input white, output white)`. Output is `1.05 × (gain × in
/// − 0.5) + 0.5`, as on macOS. Brightening lowers the input white point and
/// darkening lowers the output one, since an input point cannot exceed 1.
fn light_levels(gain: f32) -> (f32, f32, f32) {
    if (gain - 1.0).abs() < AUTO_LIGHTING_DEAD_BAND {
        return (0.0, 1.0, 1.0);
    }
    let slope = AUTO_LIGHTING_CONTRAST * gain;
    let black = (AUTO_LIGHTING_CONTRAST - 1.0) * 0.5 / slope;
    let white = (black + 1.0 / slope).min(1.0);
    (black, white, (white - black) * slope)
}

/// The scene's luminance behind a frame measured after `light_levels(gain)`
/// was applied (clipping aside).
fn scene_luma(measured: f32, gain: f32) -> f32 {
    if (gain - 1.0).abs() < AUTO_LIGHTING_DEAD_BAND {
        return measured;
    }
    (measured + (AUTO_LIGHTING_CONTRAST - 1.0) * 0.5) / (AUTO_LIGHTING_CONTRAST * gain)
}

/// Mean luminance (0..1) of a BGRA frame, sampled on a grid: exact enough to
/// steer exposure, cheap enough for an unoptimised build.
fn mean_luma(bgra: &[u8], width: u32) -> f32 {
    const STEP: usize = 4;
    let row_bytes = width as usize * 4;
    let (mut sum, mut count) = (0.0f64, 0u32);
    for row in bgra.chunks_exact(row_bytes.max(4)).step_by(STEP) {
        for pixel in row.chunks_exact(4 * STEP) {
            sum += 0.0722 * f64::from(pixel[0])
                + 0.7152 * f64::from(pixel[1])
                + 0.2126 * f64::from(pixel[2]);
            count += 1;
        }
    }
    if count == 0 {
        return AUTO_LIGHTING_TARGET_LUMA;
    }
    (sum / f64::from(count) / 255.0) as f32
}

/// Paints the decorative frame `camera_effects.m` gives macOS camera-only
/// recordings: a solid band for Coral, White, Amber and a colour of the
/// person's own, and the geometric,
/// confetti and botanical patterns at a wider band. Only the border is
/// touched.
fn draw_frame(bgra: &mut [u8], width: u32, height: u32, effects: &CameraEffects) {
    let frame = effects.frame;
    if frame == Frame::None {
        return;
    }
    let (width, height) = (width as usize, height as usize);
    let decorative = matches!(frame, Frame::Geometric | Frame::Confetti | Frame::Botanical);
    let border = (width.min(height) / if decorative { 18 } else { 80 }).max(3);
    let mut paint = |x: usize, y: usize| {
        let [r, g, b] = frame_pixel(effects, x, y, border);
        let at = (y * width + x) * 4;
        if let Some(pixel) = bgra.get_mut(at..at + 4) {
            pixel.copy_from_slice(&[b, g, r, 255]);
        }
    };
    for y in 0..height {
        if y < border || y >= height.saturating_sub(border) {
            for x in 0..width {
                paint(x, y);
            }
        } else {
            for x in (0..border.min(width)).chain(width.saturating_sub(border)..width) {
                paint(x, y);
            }
        }
    }
}

/// The frame's colour at a border pixel, RGB, matching `camera_effects.m`.
fn frame_pixel(effects: &CameraEffects, x: usize, y: usize, border: usize) -> [u8; 3] {
    match effects.frame {
        Frame::None | Frame::Coral => [255, 77, 41],
        Frame::White => [238, 240, 245],
        Frame::Amber => [255, 176, 32],
        Frame::Solid => effects.frame_rgb,
        // A repeating geometric ribbon.
        Frame::Geometric => {
            let cell = border.max(1);
            if (x / cell + y / cell) % 2 == 1 {
                [87, 131, 225]
            } else {
                [255, 77, 41]
            }
        }
        // Confetti, deterministic across frames.
        Frame::Confetti => {
            let cell = (border / 2).max(4);
            let seed = (x / cell * 7 + y / cell * 13) % 4;
            if (x % cell + y % cell) % cell > cell / 3 {
                [[247, 214, 81], [137, 107, 218], [244, 118, 129], [85, 183, 156]][seed]
            } else {
                [248, 243, 232]
            }
        }
        // Alternating leafy arcs.
        Frame::Botanical => {
            let cell = border.max(6);
            let half = cell as f64 / 2.0;
            let (dx, dy) = ((x % cell) as f64 - half, (y % cell) as f64 - half);
            if dx * dx + dy * dy < (cell * cell) as f64 * 0.19 {
                [68, 120, 82]
            } else {
                [214, 231, 207]
            }
        }
    }
}

/// Runs the selfie model on Windows ML.
struct Segmenter {
    session: LearningModelSession,
    binding: LearningModelBinding,
    input_name: HSTRING,
    output_name: HSTRING,
    shape: Vec<i64>,
    channels_first: bool,
    /// Model input width and height.
    size: (usize, usize),
    scaler: Option<(u32, u32, scaling::Context)>,
    source: frame::Video,
    rgb: frame::Video,
    packed: Vec<u8>,
    input: Vec<f32>,
    output: Vec<f32>,
}

impl Segmenter {
    fn load(path: &Path) -> Result<Self, String> {
        let path = plain_path(path);
        if !path.is_file() {
            return Err(format!("segmentation model missing at {}", path.display()));
        }
        let model = LearningModel::LoadFromFilePath(&HSTRING::from(path.as_os_str()))
            .map_err(|e| format!("load segmentation model: {e}"))?;
        let input = model
            .InputFeatures()
            .and_then(|features| features.GetAt(0))
            .map_err(|e| format!("segmentation model input: {e}"))?;
        let output = model
            .OutputFeatures()
            .and_then(|features| features.GetAt(0))
            .map_err(|e| format!("segmentation model output: {e}"))?;
        let input_name = input.Name().map_err(|e| e.to_string())?;
        let output_name = output.Name().map_err(|e| e.to_string())?;
        let descriptor: TensorFeatureDescriptor = input
            .cast()
            .map_err(|e| format!("segmentation model input is not a tensor: {e}"))?;
        let dims = descriptor.Shape().map_err(|e| e.to_string())?;
        let mut shape = vec![0i64; dims.Size().map_err(|e| e.to_string())? as usize];
        dims.GetMany(0, &mut shape).map_err(|e| e.to_string())?;
        // A free batch dimension is reported as -1.
        for dim in &mut shape {
            if *dim < 1 {
                *dim = 1;
            }
        }
        let (channels_first, size) = match shape.as_slice() {
            [1, 3, h, w] => (true, (*w as usize, *h as usize)),
            [1, h, w, 3] => (false, (*w as usize, *h as usize)),
            other => return Err(format!("unexpected segmentation input shape {other:?}")),
        };

        // The model is small enough that the CPU beats a GPU round trip.
        let device = LearningModelDevice::Create(LearningModelDeviceKind::Cpu)
            .map_err(|e| format!("segmentation device: {e}"))?;
        let session = LearningModelSession::CreateFromModelOnDevice(&model, &device)
            .map_err(|e| format!("segmentation session: {e}"))?;
        let binding = LearningModelBinding::CreateFromSession(&session)
            .map_err(|e| format!("segmentation binding: {e}"))?;
        let pixels = size.0 * size.1;
        Ok(Self {
            session,
            binding,
            input_name,
            output_name,
            shape,
            channels_first,
            size,
            scaler: None,
            source: frame::Video::empty(),
            rgb: frame::Video::new(Pixel::RGB24, size.0 as u32, size.1 as u32),
            packed: vec![0; pixels * 3],
            input: vec![0.0; pixels * 3],
            output: vec![0.0; pixels],
        })
    }

    /// Returns the mask of `region` in a frame `frame_width` pixels wide, at
    /// the model's size: 255 for person.
    fn segment(&mut self, bgra: &[u8], frame_width: usize, region: Region) -> Result<Vec<u8>, String> {
        let (model_width, model_height) = self.size;
        let (width, height) = (region.width as u32, region.height as u32);
        if self.scaler.as_ref().map(|(w, h, _)| (*w, *h)) != Some((width, height)) {
            let scaler = scaling::Context::get(
                Pixel::BGRA,
                width,
                height,
                Pixel::RGB24,
                model_width as u32,
                model_height as u32,
                scaling::flag::Flags::AREA,
            )
            .map_err(|e| format!("segmentation scaler: {e}"))?;
            self.scaler = Some((width, height, scaler));
            self.source = frame::Video::new(Pixel::BGRA, width, height);
        }
        fill_rows(&mut self.source, |y, target| {
            let start = ((region.y + y) * frame_width + region.x) * 4;
            target.copy_from_slice(&bgra[start..start + target.len()]);
        });
        let (_, _, scaler) = self.scaler.as_mut().ok_or("segmentation scaler missing")?;
        scaler
            .run(&self.source, &mut self.rgb)
            .map_err(|e| format!("segmentation scale: {e}"))?;
        copy_from_plane(&self.rgb, 0, &mut self.packed, model_width * 3);

        let pixels = model_width * model_height;
        for (index, rgb) in self.packed.chunks_exact(3).enumerate() {
            for (channel, value) in rgb.iter().enumerate() {
                let slot = if self.channels_first {
                    channel * pixels + index
                } else {
                    index * 3 + channel
                };
                self.input[slot] = *value as f32 / 255.0;
            }
        }

        let tensor = TensorFloat::CreateFromShapeArrayAndDataArray(&self.shape, &self.input)
            .map_err(|e| format!("segmentation input: {e}"))?;
        self.binding
            .Bind(&self.input_name, &tensor)
            .map_err(|e| format!("segmentation bind: {e}"))?;
        let result = self
            .session
            .Evaluate(&self.binding, &HSTRING::new())
            .map_err(|e| format!("segmentation run: {e}"))?;
        let output: TensorFloat = result
            .Outputs()
            .and_then(|outputs| outputs.Lookup(&self.output_name))
            .and_then(|value| value.cast())
            .map_err(|e| format!("segmentation output: {e}"))?;
        let values = output.GetAsVectorView().map_err(|e| e.to_string())?;
        let count = values
            .GetMany(0, &mut self.output)
            .map_err(|e| format!("segmentation output: {e}"))? as usize;
        if count < pixels {
            return Err(format!("segmentation output has {count} values, expected {pixels}"));
        }
        Ok(self.output[..pixels].iter().map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8).collect())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CompositeKey {
    width: u32,
    height: u32,
    /// Touch up strength in whole percent, 0 when off.
    touch_up: u8,
    auto_lighting: bool,
}

/// The FFmpeg graph that applies Touch up and the exposure gain.
struct Compositor {
    key: CompositeKey,
    graph: filter::Graph,
    /// The exposure gain the graph currently applies.
    gain: f32,
    next_pts: i64,
    /// Capture times of frames still inside the graph, by pts.
    pending: VecDeque<(i64, Instant)>,
}

fn graph_spec(key: CompositeKey) -> String {
    let CompositeKey { width, height, .. } = key;
    let mut spec = format!(
        "buffer@camera=video_size={width}x{height}:pix_fmt=bgra:time_base=1/30:pixel_aspect=1/1"
    );
    if key.touch_up > 0 {
        // The bubble's soft focus: a downscaled copy drawn back over the
        // frame. `blend` keeps `all_opacity` of its first input, so the
        // sharp frame gets what the soft copy leaves.
        let (downscale, soft_opacity) = touch_up_blend(key.touch_up);
        let soft_width = even((f64::from(width) / downscale).round() as u32);
        let soft_height = even((f64::from(height) / downscale).round() as u32);
        // Mixed in YUV, where FFmpeg's `blend` is far cheaper than in RGB.
        spec.push_str(&format!(
            ",format=yuv420p[mix];[mix]split[sharp][soft];\
             [soft]scale={soft_width}:{soft_height}:flags=bilinear,scale={width}:{height}:flags=bilinear[softened];\
             [sharp][softened]blend=all_mode=normal:all_opacity={:.3},format=bgra",
            1.0 - soft_opacity
        ));
    }
    if key.auto_lighting {
        // Identity until the first measured gain arrives by command.
        spec.push_str(&format!(",{LIGHT_FILTER}"));
    }
    spec.push_str(",buffersink@out");
    spec
}

impl Compositor {
    fn build(key: CompositeKey) -> Result<Self, String> {
        let spec = graph_spec(key);
        let mut graph = filter::Graph::new();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        // SAFETY: Category 8 — FFI contract. Set on a graph with no filters
        // yet, which is when FFmpeg reads it.
        unsafe { (*graph.as_mut_ptr()).nb_threads = threads as _ };
        graph
            .parse(&spec)
            .map_err(|e| format!("camera effect graph: {e}"))?;
        graph
            .validate()
            .map_err(|e| format!("camera effect graph: {e}"))?;
        Ok(Self {
            key,
            graph,
            gain: 1.0,
            next_pts: 0,
            pending: VecDeque::new(),
        })
    }

    /// Runs one frame through the graph, measuring and easing the auto-lighting
    /// gain on the way out.
    fn push(
        &mut self,
        bgra: &[u8],
        captured_at: Instant,
        lighting: &mut Lighting,
    ) -> Result<Vec<Composited>, String> {
        let CompositeKey { width, height, .. } = self.key;
        if self.key.auto_lighting && self.gain != lighting.gain {
            self.set_gain(lighting.gain)?;
        }
        let pts = self.next_pts;
        self.next_pts += 1;

        // Adding a frame hands its data to the graph, so each tick needs fresh ones.
        let mut camera = frame::Video::new(Pixel::BGRA, width, height);
        copy_into_plane(&mut camera, 0, bgra, width as usize * 4);
        camera.set_pts(Some(pts));
        self.add("buffer@camera", &camera)?;
        self.pending.push_back((pts, captured_at));

        let mut finished = Vec::new();
        loop {
            let mut output = frame::Video::empty();
            let pulled = self
                .graph
                .get("buffersink@out")
                .ok_or("camera effect output missing")?
                .sink()
                .frame(&mut output);
            if pulled.is_err() {
                break;
            }
            let at = match output.pts() {
                Some(pts) => {
                    while self.pending.front().is_some_and(|(queued, _)| *queued < pts) {
                        self.pending.pop_front();
                    }
                    self.pending
                        .front()
                        .filter(|(queued, _)| *queued == pts)
                        .map(|(_, at)| *at)
                        .unwrap_or(captured_at)
                }
                None => captured_at,
            };
            let mut pixels = Vec::new();
            copy_from_plane(&output, 0, &mut pixels, width as usize * 4);
            if self.key.auto_lighting {
                // As on macOS: probe every few frames and ease toward the
                // gain that would bring the scene to mid-grey. The frame was
                // measured after the gain, so that is undone first.
                if lighting.frames % AUTO_LIGHTING_PROBE_INTERVAL == 0 {
                    let scene = scene_luma(mean_luma(&pixels, width), self.gain);
                    lighting.gain = next_gain(lighting.gain, scene);
                }
                lighting.frames = lighting.frames.wrapping_add(1);
            }
            finished.push((pixels, at));
        }
        // Never hold on to times for frames the graph has already dropped.
        while self.pending.len() > 8 {
            self.pending.pop_front();
        }
        Ok(finished)
    }

    /// Points the running `colorlevels` at the exposure for `gain`.
    fn set_gain(&mut self, gain: f32) -> Result<(), String> {
        let (black, white, output) = light_levels(gain);
        let mut light = self
            .graph
            .get(LIGHT_FILTER)
            .ok_or("camera lighting filter missing")?;
        let commands = [
            ("rimin", black),
            ("gimin", black),
            ("bimin", black),
            ("rimax", white),
            ("gimax", white),
            ("bimax", white),
            ("romax", output),
            ("gomax", output),
            ("bomax", output),
        ];
        for (option, value) in commands {
            let command = CString::new(option).map_err(|e| e.to_string())?;
            let argument = CString::new(format!("{value:.5}")).map_err(|e| e.to_string())?;
            // SAFETY: Category 8 — FFI contract. The filter context belongs
            // to this graph, both strings are NUL-terminated, and no response
            // buffer is requested.
            let status = unsafe {
                ffmpeg::ffi::avfilter_process_command(
                    light.as_mut_ptr(),
                    command.as_ptr(),
                    argument.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    0,
                )
            };
            if status < 0 {
                return Err(format!("camera lighting {option}: {}", ffmpeg::Error::from(status)));
            }
        }
        self.gain = gain;
        Ok(())
    }

    fn add(&mut self, name: &str, frame: &frame::Video) -> Result<(), String> {
        self.graph
            .get(name)
            .ok_or_else(|| format!("camera effect input {name} missing"))?
            .source()
            .add(frame)
            .map_err(|e| format!("camera effect input: {e}"))
    }
}

fn fill_rows(frame: &mut frame::Video, mut fill: impl FnMut(usize, &mut [u8])) {
    let (width, height) = (frame.width() as usize, frame.height() as usize);
    let stride = frame.stride(0);
    let data = frame.data_mut(0);
    for y in 0..height {
        fill(y, &mut data[y * stride..y * stride + width * 4]);
    }
}

fn copy_into_plane(frame: &mut frame::Video, plane: usize, source: &[u8], row_bytes: usize) {
    let stride = frame.stride(plane);
    let data = frame.data_mut(plane);
    for (y, row) in source.chunks_exact(row_bytes).enumerate() {
        data[y * stride..y * stride + row_bytes].copy_from_slice(row);
    }
}

/// Rows are appended rather than written into a zero-filled buffer: zeroing
/// megabytes element by element is what made this slow in dev builds.
fn copy_from_plane(frame: &frame::Video, plane: usize, target: &mut Vec<u8>, row_bytes: usize) {
    let height = frame.height() as usize;
    let stride = frame.stride(plane);
    let data = frame.data(plane);
    target.clear();
    target.reserve(row_bytes * height);
    for y in 0..height {
        target.extend_from_slice(&data[y * stride..y * stride + row_bytes]);
    }
}

fn even(value: u32) -> u32 {
    (value & !1).max(2)
}

/// Where the bundled model lives next to the executable.
pub fn model_path(resource_dir: &Path) -> PathBuf {
    resource_dir.join("segmentation").join(MODEL_FILE)
}

/// Tauri reports resource paths in the `\\?\C:\…` form; Windows ML is only
/// given plain drive paths, which is what that form stands for.
fn plain_path(path: &Path) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> CompositeKey {
        CompositeKey {
            width: 64,
            height: 36,
            touch_up: 0,
            auto_lighting: false,
        }
    }

    fn times(frames: &[VideoFrame]) -> Vec<Instant> {
        frames.iter().map(|frame| frame.captured_at).collect()
    }

    /// The YUV round trip moves colours by a step or two.
    fn assert_close(pixel: &[u8], expected: [u8; 4]) {
        for (channel, expected) in pixel.iter().zip(expected) {
            assert!((*channel as i32 - expected as i32).abs() <= 4, "{pixel:?} vs {expected:?}");
        }
    }

    fn run_pixels(
        compositor: &mut Compositor,
        bgra: &[u8],
        frames: usize,
        lighting: &mut Lighting,
    ) -> Vec<Composited> {
        let mut out = Vec::new();
        for _ in 0..frames {
            out.extend(compositor.push(bgra, Instant::now(), lighting).unwrap());
        }
        out
    }

    fn camera(width: u32, height: u32, bgra: [u8; 4]) -> VideoFrame {
        VideoFrame {
            bgra: bgra.repeat((width * height) as usize),
            width,
            height,
            captured_at: Instant::now(),
        }
    }

    /// The left half of the frame is person.
    fn half_mask(width: usize, height: usize) -> MaskFrame {
        MaskFrame {
            data: (0..256 * 256).map(|i| if i % 256 < 128 { 255 } else { 0 }).collect(),
            width: 256,
            height: 256,
            region: Region::whole(width, height),
        }
    }

    #[test]
    fn canvas_replaces_the_background_and_keeps_the_person() {
        let effects = CameraEffects {
            background: Background::Remove,
            canvas: Canvas::Solid,
            canvas_rgb: [1, 2, 3],
            ..CameraEffects::default()
        };
        let mut frame = camera(640, 360, [200, 100, 50, 255]);
        Cutout::new().apply(&mut frame, &half_mask(640, 360), &effects).unwrap();
        let pixel = |x: usize| &frame.bgra[(180 * 640 + x) * 4..][..4];
        assert_eq!(pixel(20), [200, 100, 50, 255]);
        assert_eq!(pixel(620), [3, 2, 1, 255]);
    }

    #[test]
    fn blur_keeps_a_flat_scene_flat() {
        let effects = CameraEffects {
            background: Background::Blur,
            ..CameraEffects::default()
        };
        // Not a strong blue or green, which would count as a screen.
        let mut frame = camera(640, 360, [140, 120, 100, 255]);
        Cutout::new().apply(&mut frame, &half_mask(640, 360), &effects).unwrap();
        for pixel in frame.bgra.chunks_exact(4) {
            assert_close(pixel, [140, 120, 100, 255]);
        }
    }

    #[test]
    fn full_hd_cutout_cost() {
        for background in [Background::Blur, Background::Remove] {
            let effects = CameraEffects {
                background,
                canvas: Canvas::Sunset,
                ..CameraEffects::default()
            };
            let mask = half_mask(1920, 1080);
            let mut cutout = Cutout::new();
            let mut spent = Duration::ZERO;
            for index in 0..13 {
                let mut frame = camera(1920, 1080, [90, 120, 160, 255]);
                let started = Instant::now();
                cutout.apply(&mut frame, &mask, &effects).unwrap();
                // The first frames paint the canvas and fill the caches.
                if index >= 3 {
                    spent += started.elapsed();
                }
            }
            eprintln!("{background:?} 1080p cut-out: {:?} per frame", spent / 10);
        }
    }

    /// Pushes `count` frames through a pipeline and returns what came out
    /// (capture times, in order) and every error it reported.
    fn run_pipeline(
        model: PathBuf,
        settings: Option<FrameSettings>,
        count: usize,
    ) -> (Vec<Instant>, Vec<VideoFrame>, Vec<String>) {
        crate::encoder::Mp4Encoder::init_global();
        let (frames_tx, frames_rx) = std_mpsc::channel();
        let (errors_tx, errors_rx) = std_mpsc::channel();
        let pipeline = EffectsPipeline::start(
            model,
            Box::new(move || settings),
            Box::new(move |frame: VideoFrame| {
                assert_eq!(frame.bgra.len(), 320 * 180 * 4);
                frames_tx.send(frame).is_ok()
            }),
            Box::new(move |message| {
                let _ = errors_tx.send(message);
            }),
        )
        .unwrap();
        let mut pushed = Vec::new();
        for _ in 0..count {
            let captured_at = Instant::now();
            let frame = VideoFrame {
                bgra: [90u8, 120, 160, 255].repeat(320 * 180),
                width: 320,
                height: 180,
                captured_at,
            };
            if pipeline.push(frame) {
                pushed.push(captured_at);
            }
            // Slower than the pipeline, so nothing is dropped for being full.
            std::thread::sleep(Duration::from_millis(60));
        }
        pipeline.finish();
        (pushed, frames_rx.try_iter().collect(), errors_rx.try_iter().collect())
    }

    fn blur() -> FrameSettings {
        FrameSettings {
            effects: CameraEffects {
                background: Background::Blur,
                canvas: Canvas::Transparent,
                frame: Frame::None,
                ..CameraEffects::default()
            },
            look: Look::default(),
        }
    }

    #[test]
    fn extended_resource_paths_load() {
        assert_eq!(plain_path(Path::new(r"\\?\S:\app\model.onnx")), PathBuf::from(r"S:\app\model.onnx"));
        assert_eq!(plain_path(Path::new(r"\\?\UNC\host\share\m.onnx")), PathBuf::from(r"\\?\UNC\host\share\m.onnx"));
        assert_eq!(plain_path(Path::new(r"C:\m.onnx")), PathBuf::from(r"C:\m.onnx"));

        let path = model_path(Path::new(env!("CARGO_MANIFEST_DIR")));
        if !path.is_file() {
            return;
        }
        let verbatim = PathBuf::from(format!(r"\\?\{}", path.display()));
        crate::encoder::Mp4Encoder::init_global();
        assert!(Segmenter::load(&verbatim).is_ok());
    }

    #[test]
    fn pipeline_passes_frames_through_in_order_without_an_effect() {
        let (pushed, delivered, errors) = run_pipeline(PathBuf::from("unused.onnx"), None, 5);
        assert_eq!(times(&delivered), pushed);
        assert!(errors.is_empty());
    }

    #[test]
    fn pipeline_drops_frames_and_reports_once_when_the_effect_fails() {
        let (_, delivered, errors) =
            run_pipeline(PathBuf::from("does-not-exist.onnx"), Some(blur()), 4);
        assert!(delivered.is_empty(), "no frame may be recorded without its effect");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("missing"));
    }

    #[test]
    fn pipeline_composites_every_frame_with_its_own_mask() {
        let path = model_path(Path::new(env!("CARGO_MANIFEST_DIR")));
        if !path.is_file() {
            return;
        }
        let (pushed, delivered, errors) = run_pipeline(path, Some(blur()), 8);
        assert!(errors.is_empty(), "{errors:?}");
        let delivered = times(&delivered);
        // The compositor may hold the newest frame back until the next arrives.
        assert!(delivered.len() + 1 >= pushed.len(), "{} of {}", delivered.len(), pushed.len());
        assert_eq!(delivered[..], pushed[..delivered.len()]);
    }

    /// Renders the portrait as a 1080p camera frame cut out over green, plus
    /// a zoomed crop of the hair edge, for judging edge quality by eye. Run
    /// with `CLIPY_SEGMENTATION_PORTRAIT` and `CLIPY_CUTOUT_OUT` set.
    #[test]
    #[ignore]
    fn render_portrait_cutout() {
        let (Ok(portrait), Ok(out)) = (
            std::env::var("CLIPY_SEGMENTATION_PORTRAIT"),
            std::env::var("CLIPY_CUTOUT_OUT"),
        ) else {
            return;
        };
        crate::encoder::Mp4Encoder::init_global();
        let (width, height) = (1920u32, 1080u32);
        let person = image::imageops::resize(
            &image::open(portrait).unwrap().to_rgba8(),
            865,
            1080,
            image::imageops::FilterType::Triangle,
        );
        let mut camera = image::RgbaImage::from_pixel(width, height, image::Rgba([120, 110, 100, 255]));
        image::imageops::overlay(&mut camera, &person, 528, 0);
        let bgra: Vec<u8> = camera.pixels().flat_map(|p| [p[2], p[1], p[0], 255]).collect();

        let path = model_path(Path::new(env!("CARGO_MANIFEST_DIR")));
        let mut segmenter = Ok(Segmenter::load(&path).unwrap());
        let mut focus = Focus::default();
        let mut cutout = Cutout::new();
        let effects = CameraEffects {
            background: Background::Remove,
            canvas: Canvas::Solid,
            canvas_rgb: [0, 200, 0],
            ..CameraEffects::default()
        };
        let mut result = Vec::new();
        for _ in 0..5 {
            let mut frame = VideoFrame { bgra: bgra.clone(), width, height, captured_at: Instant::now() };
            let mask = mask_for(&mut segmenter, &mut focus, &frame).unwrap();
            cutout.apply(&mut frame, &mask, &effects).unwrap();
            result = frame.bgra;
        }
        let rgba: Vec<u8> = result.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let result = image::RgbaImage::from_raw(width, height, rgba).unwrap();
        result.save(&out).unwrap();
        let crop = image::imageops::crop_imm(&result, 800, 0, 320, 320).to_image();
        image::imageops::resize(&crop, 640, 640, image::imageops::FilterType::Nearest)
            .save(out.replace(".png", "-zoom.png"))
            .unwrap();
    }

    /// Where a composite's time goes, stage by stage. Run on demand with
    /// `cargo test --lib composite_stage_costs -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn composite_stage_costs() {
        crate::encoder::Mp4Encoder::init_global();
        let (w, h) = (1920u32, 1080u32);
        let bgra = [90u8, 120, 160, 255].repeat((w * h) as usize);
        let time = |label: &str, tail: &str| {
            let mut graph = filter::Graph::new();
            unsafe { (*graph.as_mut_ptr()).nb_threads = 4 };
            graph
                .parse(&format!(
                    "buffer@camera=video_size={w}x{h}:pix_fmt=bgra:time_base=1/30:pixel_aspect=1/1,{tail},buffersink@out"
                ))
                .unwrap();
            graph.validate().unwrap();
            let mut total = Duration::ZERO;
            for pts in 0..12 {
                let mut camera = frame::Video::new(Pixel::BGRA, w, h);
                copy_into_plane(&mut camera, 0, &bgra, w as usize * 4);
                camera.set_pts(Some(pts));
                let started = Instant::now();
                graph.get("buffer@camera").unwrap().source().add(&camera).unwrap();
                let mut out = frame::Video::empty();
                let _ = graph.get("buffersink@out").unwrap().sink().frame(&mut out);
                if pts >= 2 {
                    total += started.elapsed();
                }
            }
            eprintln!("{label:>28}: {:?}", total / 10);
        };
        time("null", "null");
        time("to yuv420p to bgra", "format=yuv420p,format=bgra");

        let started = Instant::now();
        for _ in 0..10 {
            let mut camera = frame::Video::new(Pixel::BGRA, w, h);
            copy_into_plane(&mut camera, 0, &bgra, w as usize * 4);
            let mut back = Vec::new();
            copy_from_plane(&camera, 0, &mut back, w as usize * 4);
        }
        eprintln!("{:>28}: {:?}", "rust copies in+out", started.elapsed() / 10);
    }

    #[test]
    fn frames_keep_their_capture_time() {
        crate::encoder::Mp4Encoder::init_global();
        let mut compositor = Compositor::build(CompositeKey { touch_up: 50, ..key() }).unwrap();
        let bgra = [240u8, 246, 250, 255].repeat(64 * 36);
        let first = Instant::now();
        let second = first + Duration::from_millis(33);
        let mut lighting = Lighting::default();
        let mut out = compositor.push(&bgra, first, &mut lighting).unwrap();
        out.extend(compositor.push(&bgra, second, &mut lighting).unwrap());
        assert_eq!(out.first().map(|(_, at)| *at), Some(first));
        assert_close(&out[0].0[..4], [240, 246, 250, 255]);
    }

    /// Needs the converted model in `src-tauri/segmentation`.
    #[test]
    fn bundled_model_loads_and_runs_on_windows_ml() {
        let path = model_path(Path::new(env!("CARGO_MANIFEST_DIR")));
        if !path.is_file() {
            eprintln!("skipping: {} not present", path.display());
            return;
        }
        crate::encoder::Mp4Encoder::init_global();
        let mut segmenter = Segmenter::load(&path).unwrap();
        let (model_width, model_height) = segmenter.size;
        assert_eq!((model_width, model_height), (256, 256));
        let bgra = [128u8, 128, 128, 255].repeat(320 * 180);
        let started = Instant::now();
        let mask = segmenter.segment(&bgra, 320, Region::whole(320, 180)).unwrap();
        assert_eq!(mask.len(), model_width * model_height);
        let part = Region { x: 100, y: 20, width: 96, height: 160 };
        assert_eq!(segmenter.segment(&bgra, 320, part).unwrap().len(), mask.len());
        eprintln!("segmentation took {:?}", started.elapsed());

        // Opt-in check against a real photo of a person.
        let Ok(portrait) = std::env::var("CLIPY_SEGMENTATION_PORTRAIT") else {
            return;
        };
        let image = image::open(portrait).unwrap().to_rgba8();
        let (width, height) = image.dimensions();
        let bgra: Vec<u8> = image
            .pixels()
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], 255])
            .collect();
        let started = Instant::now();
        let whole = Region::whole(width as usize, height as usize);
        let mask = segmenter.segment(&bgra, width as usize, whole).unwrap();
        let person = mask.iter().filter(|value| **value > 127).count() as f64 / mask.len() as f64;
        eprintln!("portrait: {:.1}% person in {:?}", person * 100.0, started.elapsed());
        assert!((0.3..0.7).contains(&person), "person share {person}");
    }

    fn framed(frame: Frame) -> CameraEffects {
        CameraEffects { frame, ..CameraEffects::default() }
    }

    #[test]
    fn frames_are_painted_only_on_the_border() {
        let (width, height) = (64u32, 36u32);
        let mut bgra = [255u8; 4].repeat(64 * 36);
        draw_frame(&mut bgra, width, height, &framed(Frame::Coral));
        // The band is max(3, 36 / 80) = 3 pixels, in BGRA.
        assert_eq!(&bgra[..4], &[41, 77, 255, 255]);
        let inside = (3 * 64 + 3) * 4;
        assert_eq!(&bgra[inside..inside + 4], &[255, 255, 255, 255]);
        let centre = (18 * 64 + 32) * 4;
        assert_eq!(&bgra[centre..centre + 4], &[255, 255, 255, 255]);
        let right_edge = (18 * 64 + 63) * 4;
        assert_eq!(&bgra[right_edge..right_edge + 4], &[41, 77, 255, 255]);

        // A colour of the person's own is the same plain band.
        let mut custom = [255u8; 4].repeat(64 * 36);
        let effects = CameraEffects { frame_rgb: [18, 52, 86], ..framed(Frame::Solid) };
        draw_frame(&mut custom, width, height, &effects);
        assert_eq!(&custom[..4], &[86, 52, 18, 255]);
        assert_eq!(&custom[inside..inside + 4], &[255, 255, 255, 255]);

        let mut none = [255u8; 4].repeat(64 * 36);
        draw_frame(&mut none, width, height, &framed(Frame::None));
        assert!(none.iter().all(|byte| *byte == 255));

        // Decorative frames alternate along the band.
        let mut geometric = [0u8; 4].repeat(64 * 36);
        draw_frame(&mut geometric, width, height, &framed(Frame::Geometric));
        let first_cell = (64 + 1) * 4;
        assert_eq!(&geometric[first_cell..first_cell + 4], &[41, 77, 255, 255]);
        let next_cell = (64 + 3) * 4;
        assert_eq!(&geometric[next_cell..next_cell + 4], &[225, 131, 87, 255]);
    }

    #[test]
    fn touch_up_softens_edges_but_not_flat_colour() {
        crate::encoder::Mp4Encoder::init_global();
        let key = CompositeKey {
            touch_up: 100,
            ..key()
        };
        let mut lighting = Lighting::default();
        let flat = [200u8, 100, 50, 255].repeat(64 * 36);
        let mut compositor = Compositor::build(key).unwrap();
        let out = run_pixels(&mut compositor, &flat, 3, &mut lighting);
        assert!(!out.is_empty(), "graph produced no frames");
        assert_close(&out[0].0[..4], [200, 100, 50, 255]);

        // Two halves: the seam softens, the far sides stay as they were.
        let split: Vec<u8> = (0..64 * 36)
            .flat_map(|i| if i % 64 < 32 { [200u8, 100, 50, 255] } else { [20, 40, 60, 255] })
            .collect();
        let mut compositor = Compositor::build(key).unwrap();
        let out = run_pixels(&mut compositor, &split, 3, &mut lighting);
        let pixel = |x: usize| &out[0].0[(18 * 64 + x) * 4..(18 * 64 + x) * 4 + 4];
        assert_close(pixel(2), [200, 100, 50, 255]);
        assert_close(pixel(61), [20, 40, 60, 255]);
        let seam = pixel(31);
        assert!(seam[0] > 30 && seam[0] < 190, "seam is mixed: {seam:?}");
    }

    #[test]
    fn auto_lighting_eases_exposure_toward_mid_grey() {
        crate::encoder::Mp4Encoder::init_global();
        let key = CompositeKey {
            auto_lighting: true,
            ..key()
        };
        let mut lighting = Lighting::default();
        let dark = [30u8, 30, 30, 255].repeat(64 * 36);
        let mut compositor = Compositor::build(key).unwrap();
        let out = run_pixels(&mut compositor, &dark, 48, &mut lighting);
        assert!(out.len() >= 40, "{} frames", out.len());
        assert!(lighting.gain > 1.2, "gain eased up: {}", lighting.gain);
        let (first, last) = (out[0].0[0], out[out.len() - 1].0[0]);
        assert!(last > first + 5, "{first} -> {last}");

        // A bright scene brings it back down.
        let bright = [240u8, 240, 240, 255].repeat(64 * 36);
        let out = run_pixels(&mut compositor, &bright, 96, &mut lighting);
        assert!(lighting.gain < 1.0, "gain eased down: {}", lighting.gain);
        assert!(out[out.len() - 1].0[0] < 235);
    }

    #[test]
    fn light_levels_reach_full_output_in_both_directions() {
        assert_eq!(light_levels(1.0), (0.0, 1.0, 1.0));
        // 1.05 × (1.25 × in − 0.5) + 0.5 = 1.3125 × in − 0.025
        let (black, white, output) = light_levels(1.25);
        assert!((black - 0.025 / 1.3125).abs() < 1e-5);
        assert!((white - (black + 1.0 / 1.3125)).abs() < 1e-5 && white < 1.0);
        assert!((output - 1.0).abs() < 1e-5);
        let (black, white, output) = light_levels(0.85);
        assert!((white - 1.0).abs() < 1e-6);
        assert!((output - (1.0 - black) * 0.8925).abs() < 1e-5 && output < 1.0);
        // The scene's luminance is recovered from a lit frame.
        assert!((scene_luma(0.3, 1.0) - 0.3).abs() < 1e-6);
        assert!((scene_luma(1.3125 * 0.3 - 0.025, 1.25) - 0.3).abs() < 1e-5);
    }

    #[test]
    fn mean_luma_samples_the_frame() {
        let grey = [128u8, 128, 128, 255].repeat(64 * 36);
        assert!((mean_luma(&grey, 64) - 128.0 / 255.0).abs() < 1e-3);
        assert_eq!(mean_luma(&[], 64), AUTO_LIGHTING_TARGET_LUMA);
    }

    #[test]
    fn pipeline_keeps_the_frame_and_look_with_an_original_background() {
        let coral = FrameSettings {
            effects: CameraEffects {
                frame: Frame::Coral,
                ..CameraEffects::default()
            },
            look: Look::default(),
        };
        let (pushed, delivered, errors) =
            run_pipeline(PathBuf::from("unused.onnx"), Some(coral), 4);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(times(&delivered), pushed);
        assert_eq!(&delivered[0].bgra[..4], &[41, 77, 255, 255]);

        let touched = FrameSettings {
            look: Look {
                touch_up: 0.5,
                auto_lighting: true,
            },
            ..coral
        };
        let (pushed, delivered, errors) =
            run_pipeline(PathBuf::from("unused.onnx"), Some(touched), 4);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!delivered.is_empty() && delivered.len() <= pushed.len());
        assert_eq!(&delivered[0].bgra[..4], &[41, 77, 255, 255]);
        // Only the border is painted; the picture came through the graph.
        let centre = (90 * 320 + 160) * 4;
        assert_close(&delivered[0].bgra[centre..centre + 4], [90, 120, 160, 255]);
    }
}
