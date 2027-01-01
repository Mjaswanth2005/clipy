//! Writes the edited video: the parts that stay, one after another. `copy`
//! does it without encoding everything again; where it can't, all of it is
//! encoded here with the recorder's own encoder, so that a cut can be
//! anywhere, not only at a keyframe.
//!
//! Sound and picture are read through two separate readers and handed to the
//! encoder in the order they play. A recording has no fixed frame rate (a
//! still screen gives few frames), so every frame keeps its own time.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, bail, Context, Result};
use ffmpeg::{codec, format, frame, media, software, ChannelLayout, Rational};

use super::copy;
use super::look::{Look, Painter};
use super::music::{Bed, Track};
use super::plan::{Plan, Span};
use crate::encoder::{Config, Mp4Encoder};

pub(super) const SOUND_RATE: u32 = 48_000;
/// Each side of a cut fades this long, or it clicks.
const FADE_SAMPLES: usize = 8 * SOUND_RATE as usize / 1000;
/// A frame shorter than this after the last one is only there to give the
/// last picture its length.
pub(super) const LAST_FRAME_US: i64 = 33_000;
/// Jumping over a cut costs a seek and up to one keyframe distance of
/// decoding, so only a long cut is worth it.
const SEEK_OVER_US: i64 = 8_000_000;
/// Source samples may drift this far from their own times before they are
/// put back in place.
const DRIFT_SAMPLES: i64 = 20 * SOUND_RATE as i64 / 1000;

pub(crate) const CANCELLED: &str = "The edit was cancelled";

/// Writes the parts of `source` that `plan` keeps to `output`. `progress`
/// gets 0 to 1.
pub(crate) fn render(
    source: &Path,
    output: &Path,
    plan: &Plan,
    look: Look,
    music: Option<&Bed>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<()> {
    Mp4Encoder::init_global();
    if look.changes_nothing() {
        match copy::render(source, output, plan, music, cancel, progress) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) if cancel.load(Ordering::SeqCst) => return Err(error),
            Err(error) => tracing::warn!("could not copy the recording into its edit, encoding all of it: {error:#}"),
        }
    }
    encode(source, output, plan, look, music, cancel, progress)
}

/// `render`, with every frame encoded again.
pub(super) fn encode(
    source: &Path,
    output: &Path,
    plan: &Plan,
    look: Look,
    music: Option<&Bed>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<()> {
    Mp4Encoder::init_global();
    let kept = plan.kept.iter().map(span_us).collect();
    let mut video = Painted::open(Pictures::open(source, kept)?, look)?;
    let mut sound = Track::open(source, plan, music)?;
    let mut encoder = Mp4Encoder::open(
        output,
        Config {
            width: video.source.width,
            height: video.source.height,
            fps: video.source.fps,
            video_bitrate_bps: bitrate(source, plan.source_ms, video.source.width.min(video.source.height)),
        },
    )
    .context("open the video encoder")?;
    encoder.enable_silence_prefill();

    let total_us = (plan.edited_ms() * 1000) as f64;
    let mut picture = video.next()?;
    let mut samples = sound.as_mut().map_or(Ok(None), Track::next)?;
    while picture.is_some() || samples.is_some() {
        if cancel.load(Ordering::SeqCst) {
            bail!(CANCELLED);
        }
        let picture_at = picture.as_ref().map(|p| p.pts().unwrap_or(0));
        let sound_at = samples.as_ref().map(|s| s.pts().unwrap_or(0) * 1_000_000 / i64::from(SOUND_RATE));
        if sound_at.is_none_or(|sound| picture_at.is_some_and(|picture| picture <= sound)) {
            if let Some(frame) = picture.take() {
                progress((frame.pts().unwrap_or(0) as f64 / total_us).min(1.0));
                encoder.queue_video(frame)?;
            }
            picture = video.next()?;
        } else {
            if let Some(frame) = samples.take() {
                encoder.queue_audio(frame)?;
            }
            samples = sound.as_mut().map_or(Ok(None), Track::next)?;
        }
    }
    encoder.finish().context("finish the edited video")?;
    progress(1.0);
    Ok(())
}

/// The size of the picture an edit writes.
pub(crate) fn size(source: &Path) -> Result<(u32, u32)> {
    Mp4Encoder::init_global();
    let input = format::input(source).with_context(|| format!("open {}", source.display()))?;
    let stream = input.streams().best(media::Type::Video).ok_or_else(|| anyhow!("This recording has no video"))?;
    let decoder = codec::context::Context::from_parameters(stream.parameters())?.decoder().video()?;
    Ok((decoder.width() & !1, decoder.height() & !1))
}

/// Enough to lose nothing that can be seen the second time around: a quarter
/// more than the recording itself has.
fn bitrate(source: &Path, source_ms: u64, short_side: u32) -> usize {
    let base = crate::capture_health::video_bitrate_for_height(Some(short_side));
    let bytes = std::fs::metadata(source).map_or(0, |m| m.len());
    let own = usize::try_from(bytes * 8 * 1000 / source_ms.max(1)).unwrap_or(base);
    own.clamp(base, base * 4) / 4 * 5
}

/// Where a part that stays starts and ends.
pub(super) fn span_us(span: &Span) -> (i64, i64) {
    (span.start_ms as i64 * 1000, span.end_ms as i64 * 1000)
}

pub(super) fn to_us(ts: i64, base: Rational) -> i64 {
    (i128::from(ts) * 1_000_000 * i128::from(base.numerator()) / i128::from(base.denominator().max(1))) as i64
}

/// The frames of the edited video with its zoom and captions. While those
/// change, the frame on screen is drawn again and again.
struct Painted {
    source: Pictures,
    /// `None` when there is nothing to draw.
    painter: Option<Painter>,
    frame_us: i64,
    /// The frame on screen, clean, and when it was drawn last.
    shown: Option<(frame::Video, i64)>,
    ahead: Option<frame::Video>,
}

impl Painted {
    fn open(source: Pictures, look: Look) -> Result<Self> {
        let painter = if look.changes_nothing() { None } else { Some(Painter::new(look)?) };
        let frame_us = 1_000_000 / i64::from(source.fps);
        Ok(Self { source, painter, frame_us, shown: None, ahead: None })
    }

    fn next(&mut self) -> Result<Option<frame::Video>> {
        let Some(painter) = self.painter.as_mut() else {
            return self.source.next();
        };
        if self.ahead.is_none() {
            self.ahead = self.source.next()?;
        }
        // The source's last frame comes at the end of the video.
        let Some(at) = self.ahead.as_ref().map(|frame| frame.pts().unwrap_or(0)) else {
            return Ok(None);
        };
        let change = self.shown.as_ref().and_then(|(_, last)| {
            let next = painter.next_change(*last as f64 / 1000.0, self.frame_us as f64 / 1000.0)?;
            // Rounded up, so that the change has happened.
            Some(((next * 1000.0).ceil() as i64).max(last + 1))
        });
        let at = match change {
            Some(change) if change + self.frame_us / 2 < at => change,
            _ => {
                self.shown = self.ahead.take().map(|frame| (frame, at));
                at
            }
        };
        let (clean, last) = self.shown.as_mut().ok_or_else(|| anyhow!("no frame to show"))?;
        *last = at;
        let mut out = painter.paint(clean, at as f64 / 1000.0);
        out.set_pts(Some(at));
        Ok(Some(out))
    }
}

/// The frames of the edited video, in order, with their new times.
pub(super) struct Pictures {
    input: format::context::Input,
    decoder: codec::decoder::Video,
    stream: usize,
    base: Rational,
    /// The parts of the recording to give, in microseconds.
    parts: Vec<(i64, i64)>,
    /// The recording's keyframes, when they are known: then it only decodes
    /// what the parts need, and leaves the last picture as it is.
    keys: Option<Vec<i64>>,
    /// The last packet the decoder got.
    decoded_to_us: Option<i64>,
    /// Packets before this are not needed.
    skip_to_us: i64,
    width: u32,
    height: u32,
    fps: u32,
    scaler: Option<(format::Pixel, u32, u32, software::scaling::Context)>,
    /// The frame on screen at the current point of the original.
    shown: Option<frame::Video>,
    /// The one after it, and its time in the original.
    ahead: Option<(i64, frame::Video)>,
    ended: bool,
    part: usize,
    part_started: bool,
    /// Where the current part starts in the edited video.
    part_out_us: i64,
    last_out_us: Option<i64>,
}

impl Pictures {
    pub(super) fn open(source: &Path, parts: Vec<(i64, i64)>) -> Result<Self> {
        let input = format::input(source).with_context(|| format!("open {}", source.display()))?;
        let stream = input
            .streams()
            .best(media::Type::Video)
            .ok_or_else(|| anyhow!("This recording has no video"))?;
        let index = stream.index();
        let base = stream.time_base();
        let rate = f64::from(stream.avg_frame_rate());
        let mut context = codec::context::Context::from_parameters(stream.parameters())?;
        context.set_threading(codec::threading::Config::kind(codec::threading::Type::Frame));
        let decoder = context.decoder().video().context("open video decoder")?;
        let (width, height) = (decoder.width(), decoder.height());
        if width < 2 || height < 2 {
            bail!("This recording's video cannot be read");
        }
        Ok(Self {
            input,
            decoder,
            stream: index,
            base,
            parts,
            keys: None,
            decoded_to_us: None,
            skip_to_us: i64::MIN,
            width: width & !1,
            height: height & !1,
            fps: if rate.is_finite() && rate >= 1.0 { (rate.round() as u32).clamp(24, 60) } else { 30 },
            scaler: None,
            shown: None,
            ahead: None,
            ended: false,
            part: 0,
            part_started: false,
            part_out_us: 0,
            last_out_us: None,
        })
    }

    /// `open`, with the recording's keyframes.
    pub(super) fn open_with_keys(source: &Path, parts: Vec<(i64, i64)>, keys: Vec<i64>) -> Result<Self> {
        Ok(Self { keys: Some(keys), ..Self::open(source, parts)? })
    }

    pub(super) fn next(&mut self) -> Result<Option<frame::Video>> {
        loop {
            let Some((start_us, end_us)) = self.parts.get(self.part).copied() else {
                return if self.keys.is_some() { Ok(None) } else { self.last_frame() };
            };
            if !self.part_started {
                self.seek_over_cut(start_us)?;
                // What the viewer sees at the cut is the frame that was on
                // screen there, not the next one that happened to come.
                while self.look_ahead()?.is_some_and(|at| at <= start_us) {
                    self.shown = self.ahead.take().map(|(_, frame)| frame);
                }
                self.part_started = true;
                if self.shown.is_none() {
                    self.shown = self.ahead.take().map(|(_, frame)| frame);
                }
                if self.shown.is_none() {
                    bail!("This recording's video cannot be read");
                }
                return self.emit(self.part_out_us).map(Some);
            }
            match self.look_ahead()? {
                Some(at) if at < end_us => {
                    self.shown = self.ahead.take().map(|(_, frame)| frame);
                    return self.emit(self.part_out_us + at - start_us).map(Some);
                }
                _ => {
                    self.part_out_us += end_us - start_us;
                    self.part += 1;
                    self.part_started = false;
                }
            }
        }
    }

    /// The last picture once more, so that the video is as long as its sound
    /// when nothing moved on screen at the end.
    fn last_frame(&mut self) -> Result<Option<frame::Video>> {
        let at = self.part_out_us - LAST_FRAME_US;
        if self.shown.is_none() || self.last_out_us.is_none_or(|last| last + LAST_FRAME_US / 2 >= at) {
            return Ok(None);
        }
        self.emit(at).map(Some)
    }

    /// `shown` as the encoder takes it, at its new time.
    fn emit(&mut self, out_us: i64) -> Result<frame::Video> {
        let shown = self.shown.as_ref().ok_or_else(|| anyhow!("no frame to show"))?;
        let key = (shown.format(), shown.width(), shown.height());
        if self.scaler.as_ref().is_none_or(|(f, w, h, _)| (*f, *w, *h) != key) {
            let scaler = software::scaling::Context::get(
                key.0,
                key.1,
                key.2,
                format::Pixel::NV12,
                self.width,
                self.height,
                software::scaling::Flags::BILINEAR,
            )
            .context("prepare the video frames")?;
            self.scaler = Some((key.0, key.1, key.2, scaler));
        }
        let mut out = frame::Video::empty();
        if let Some((.., scaler)) = self.scaler.as_mut() {
            scaler.run(shown, &mut out).context("prepare a video frame")?;
        }
        out.set_pts(Some(out_us));
        self.last_out_us = Some(out_us);
        Ok(out)
    }

    fn seek_over_cut(&mut self, start_us: i64) -> Result<()> {
        if let Some(keys) = &self.keys {
            let before = keys.partition_point(|key| *key <= start_us);
            if let Some(key) = before.checked_sub(1).map(|n| keys[n]).filter(|key| self.decoded_to_us < Some(*key)) {
                self.decoder.flush();
                self.ahead = None;
                self.skip_to_us = key;
            }
            return Ok(());
        }
        let Some(at) = self.look_ahead()? else {
            return Ok(());
        };
        if start_us - at < SEEK_OVER_US {
            return Ok(());
        }
        // Microseconds, like AV_TIME_BASE.
        if let Err(error) = self.input.seek(start_us, ..start_us) {
            tracing::info!("could not jump over a cut, reading through it: {error}");
            return Ok(());
        }
        self.decoder.flush();
        self.ahead = None;
        self.ended = false;
        Ok(())
    }

    /// The time of the next frame of the original, decoding it if needed.
    fn look_ahead(&mut self) -> Result<Option<i64>> {
        while self.ahead.is_none() {
            let mut decoded = frame::Video::empty();
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                if let Some(ts) = decoded.timestamp().or(decoded.pts()) {
                    self.ahead = Some((to_us(ts, self.base), decoded));
                }
                continue;
            }
            if self.ended {
                return Ok(None);
            }
            match next_packet(&mut self.input, self.stream) {
                // One damaged packet costs its picture, not the edit.
                Some(packet) => {
                    let at = packet.pts().map(|ts| to_us(ts, self.base));
                    if at.is_some_and(|at| at < self.skip_to_us) {
                        continue;
                    }
                    self.decoded_to_us = at.or(self.decoded_to_us);
                    if let Err(error) = self.decoder.send_packet(&packet) {
                        tracing::warn!("skipped a damaged video packet: {error}");
                    }
                }
                None => {
                    self.ended = true;
                    let _ = self.decoder.send_eof();
                }
            }
        }
        Ok(self.ahead.as_ref().map(|(at, _)| *at))
    }
}

pub(super) fn next_packet(input: &mut format::context::Input, stream: usize) -> Option<ffmpeg::Packet> {
    input.packets().find(|(s, _)| s.index() == stream).map(|(_, packet)| packet)
}

/// To planar samples at `rate`.
fn resampler(
    format: format::Sample,
    from: ChannelLayout,
    from_rate: u32,
    layout: ChannelLayout,
    rate: u32,
) -> Result<software::resampling::Context> {
    software::resampling::Context::get(format, from, from_rate, format::Sample::F32(format::sample::Type::Planar), layout, rate)
        .context("audio resampler")
}

/// The sound of a video as planar samples, each block with its place in the
/// recording, so that a gap in the sound stays where it is.
pub(super) struct SoundReader {
    input: format::context::Input,
    decoder: codec::decoder::Audio,
    resampler: software::resampling::Context,
    stream: usize,
    base: Rational,
    rate: u32,
    layout: ChannelLayout,
    /// Where the next sample belongs if nothing is missing.
    expected: Option<i64>,
    ended: bool,
}

impl SoundReader {
    /// `None` when the recording has no sound.
    pub(super) fn open(source: &Path, rate: u32, layout: ChannelLayout) -> Result<Option<Self>> {
        Mp4Encoder::init_global();
        let input = format::input(source).with_context(|| format!("open {}", source.display()))?;
        let Some(stream) = input.streams().best(media::Type::Audio) else {
            return Ok(None);
        };
        let index = stream.index();
        let base = stream.time_base();
        let mut decoder = codec::context::Context::from_parameters(stream.parameters())?
            .decoder()
            .audio()
            .context("open audio decoder")?;
        if decoder.channel_layout().is_empty() {
            decoder.set_channel_layout(ChannelLayout::default(i32::from(decoder.channels())));
        }
        let resampler = resampler(decoder.format(), decoder.channel_layout(), decoder.rate(), layout, rate)?;
        Ok(Some(Self { input, decoder, resampler, stream: index, base, rate, layout, expected: None, ended: false }))
    }

    /// The next block and the place of its first sample.
    pub(super) fn next(&mut self) -> Result<Option<(i64, frame::Audio)>> {
        loop {
            let mut decoded = frame::Audio::empty();
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                // Many WAV files name no layout, only a number of channels.
                if decoded.channel_layout().is_empty() {
                    decoded.set_channel_layout(ChannelLayout::default(i32::from(decoded.channels())));
                }
                let input = *self.resampler.input();
                if (input.format, input.channel_layout, input.rate) != (decoded.format(), decoded.channel_layout(), decoded.rate()) {
                    self.resampler = resampler(decoded.format(), decoded.channel_layout(), decoded.rate(), self.layout, self.rate)?;
                }
                let mut block = frame::Audio::empty();
                self.resampler.run(&decoded, &mut block)?;
                if block.samples() == 0 {
                    continue;
                }
                let place = decoded
                    .timestamp()
                    .or(decoded.pts())
                    .map(|ts| to_us(ts, self.base) * i64::from(self.rate) / 1_000_000);
                let drift = DRIFT_SAMPLES * i64::from(self.rate) / i64::from(SOUND_RATE);
                let at = match (place, self.expected) {
                    (Some(place), Some(expected)) if (place - expected).abs() <= drift => expected,
                    (Some(place), _) => place,
                    (None, expected) => expected.unwrap_or(0),
                };
                self.expected = Some(at + block.samples() as i64);
                return Ok(Some((at, block)));
            }
            if self.ended {
                return Ok(None);
            }
            match next_packet(&mut self.input, self.stream) {
                Some(packet) => {
                    if let Err(error) = self.decoder.send_packet(&packet) {
                        tracing::warn!("skipped a damaged sound packet: {error}");
                    }
                }
                None => {
                    self.ended = true;
                    let _ = self.decoder.send_eof();
                }
            }
        }
    }

    /// The whole recording as one mono track that starts at 0, silent where
    /// the recording has no sound.
    pub(super) fn mono(source: &Path, rate: u32, duration_ms: u64, cancel: &AtomicBool) -> Result<Option<Vec<f32>>> {
        let Some(mut reader) = Self::open(source, rate, ChannelLayout::MONO)? else {
            return Ok(None);
        };
        // A damaged time must not ask for more memory than the recording has.
        let length = usize::try_from(duration_ms * u64::from(rate) / 1000)?;
        let mut pcm = vec![0.0_f32; length];
        while let Some((at, block)) = reader.next()? {
            if cancel.load(Ordering::SeqCst) {
                bail!(CANCELLED);
            }
            for (i, sample) in block.plane::<f32>(0)[..block.samples()].iter().enumerate() {
                let place = usize::try_from(at + i as i64).ok().and_then(|p| pcm.get_mut(p));
                if let Some(place) = place {
                    *place = if sample.is_finite() { sample.clamp(-1.0, 1.0) } else { 0.0 };
                }
            }
        }
        Ok(Some(pcm))
    }
}

/// The sound of the edited video, in order, with its new times.
pub(super) struct Sound<'a> {
    reader: SoundReader,
    kept: &'a [Span],
    source_ms: u64,
    part: usize,
    part_out: i64,
    block: Option<(i64, frame::Audio)>,
}

const fn samples(ms: u64) -> i64 {
    ms as i64 * SOUND_RATE as i64 / 1000
}

impl<'a> Sound<'a> {
    pub(super) fn open(source: &Path, plan: &'a Plan) -> Result<Option<Self>> {
        Ok(SoundReader::open(source, SOUND_RATE, ChannelLayout::STEREO)?.map(|reader| Self {
            reader,
            kept: &plan.kept,
            source_ms: plan.source_ms,
            part: 0,
            part_out: 0,
            block: None,
        }))
    }

    pub(super) fn next(&mut self) -> Result<Option<frame::Audio>> {
        loop {
            let Some(part) = self.kept.get(self.part) else {
                return Ok(None);
            };
            let (start, end) = (samples(part.start_ms), samples(part.end_ms));
            if self.block.is_none() {
                self.block = self.reader.next()?;
            }
            let Some((at, block)) = self.block.as_ref() else {
                return Ok(None);
            };
            let after = at + block.samples() as i64;
            if after <= start {
                self.block = None;
                continue;
            }
            let (from, to) = (start.max(*at), end.min(after));
            let mut out = None;
            if to > from {
                let mut frame = frame::Audio::new(block.format(), (to - from) as usize, self.reader.layout);
                frame.set_rate(SOUND_RATE);
                frame.set_pts(Some(self.part_out + from - start));
                // Only where something was cut: the recording's own start and
                // end stay as they are.
                let (fade_in, fade_out) = (part.start_ms > 0, part.end_ms < self.source_ms);
                for channel in 0..block.planes() {
                    let source = &block.plane::<f32>(channel)[(from - at) as usize..(to - at) as usize];
                    for (i, (sample, value)) in frame.plane_mut::<f32>(channel).iter_mut().zip(source).enumerate() {
                        let place = from + i as i64;
                        let mut gain = 1.0;
                        if fade_in {
                            gain *= fade(place - start);
                        }
                        if fade_out {
                            gain *= fade(end - 1 - place);
                        }
                        *sample = value * gain;
                    }
                }
                out = Some(frame);
            }
            // The block may reach into the next part.
            if after >= end {
                self.part_out += end - start;
                self.part += 1;
            } else {
                self.block = None;
            }
            if out.is_some() {
                return Ok(out);
            }
        }
    }
}

/// How loud a sample is this far from a cut.
fn fade(distance: i64) -> f32 {
    if distance >= FADE_SAMPLES as i64 {
        return 1.0;
    }
    let x = distance.max(0) as f32 / FADE_SAMPLES as f32;
    0.5 - 0.5 * (std::f32::consts::PI * x).cos()
}
