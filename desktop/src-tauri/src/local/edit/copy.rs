//! An edit without encoding the recording again: only the frames from a cut
//! to the next keyframe are encoded, the recorder's own frames are copied for
//! the rest. The website's edits work the same way (`lib/queue/copyTrim.ts`).
//!
//! What keeps it right:
//! - A copy starts at a keyframe that is on screen or comes after the cut, so
//!   no frame that was cut is in the file.
//! - Encoded frames name parameter sets (SPS and PPS) of their own, whatever
//!   encoder made the recording, and the file's header lists both kinds,
//!   because Apple's players read them only there.
//! - They are always made with libx264, which is in every FFmpeg Clipy ships
//!   and can be told which parameter set to name; hardware encoders cannot.
//! - Each join is decoded and the finished file's times are checked. When
//!   anything is off, `render` encodes the whole edit instead.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, bail, ensure, Context, Result};
use ffmpeg::{codec, color, encoder, format, media, Dictionary, Packet, Rational};

use super::aac::SoundPackets;
use super::music::{Bed, Track};
use super::plan::Plan;
use super::render::{next_packet, span_us, to_us, Pictures, CANCELLED, LAST_FRAME_US, SOUND_RATE};
use crate::avcc::{self, ParameterSets};
use crate::encoder::{
    encoder_extradata, open_audio_encoder, round_trip_decode, set_stream_extradata, write_fragmented_header,
    write_fragmented_trailer, VIDEO_TIME_BASE,
};
use crate::h264_bitstream::{self, avcc_nal_units, length_nal_units, PacketChecker, NAL_IDR_SLICE};

const MICROSECONDS: Rational = Rational(1, VIDEO_TIME_BASE);
const SAMPLES: Rational = Rational(1, SOUND_RATE as i32);
/// How many of a part's encoded frames are decoded to test it.
const TESTED_FRAMES: usize = 3;
/// More than an AAC encoder's first samples take.
const MAX_LATE_US: i64 = 50_000;

/// One frame of the recording.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shot {
    at_us: i64,
    /// Nothing before it is needed to show it or what follows.
    key: bool,
}

/// A stretch of the edited video. `times` are its frames' times there.
#[derive(Debug, PartialEq)]
enum Piece {
    /// The picture of `part` (in the recording) encoded, from the one that is
    /// on screen when it starts.
    Encode { part: (i64, i64), times: Vec<i64> },
    /// The recording's own frames from number `first` on.
    Copy { first: usize, times: Vec<i64> },
}

/// `None` when most of it would be encoded anyway. The first of `shots` has
/// to be a keyframe.
fn pieces(shots: &[Shot], kept: &[(i64, i64)]) -> Option<Vec<Piece>> {
    let mut out = Vec::new();
    let (mut out_us, mut encoded, mut copied) = (0, 0, 0);
    for &(start, end) in kept {
        // What the viewer sees at a cut is the frame that was on screen there.
        let shown = shots.partition_point(|shot| shot.at_us <= start).saturating_sub(1);
        let stop = shots.partition_point(|shot| shot.at_us < end).max(shown + 1);
        let key = (shown..stop).find(|n| shots[*n].key).unwrap_or(stop);
        let times = |frames: std::ops::Range<usize>| -> Vec<i64> {
            frames.map(|n| if n == shown { out_us } else { out_us + shots[n].at_us - start }).collect()
        };
        if key > shown {
            let until = if key < stop { shots[key].at_us } else { end };
            encoded += key - shown;
            out.push(Piece::Encode { part: (start, until), times: times(shown..key) });
        }
        if key < stop {
            copied += stop - key;
            out.push(Piece::Copy { first: key, times: times(key..stop) });
        }
        out_us += end - start;
    }
    // The last picture once more, as in `Pictures::last_frame`.
    let (Piece::Encode { times, .. } | Piece::Copy { times, .. }) = out.last()?;
    let (last, again) = (*times.last()?, out_us - LAST_FRAME_US);
    if last + LAST_FRAME_US / 2 < again {
        let end = kept.last()?.1;
        out.push(Piece::Encode { part: (end - LAST_FRAME_US, end), times: vec![again] });
    }
    (encoded <= copied).then_some(out)
}

/// A recording whose frames can be copied.
struct Recording {
    shots: Vec<Shot>,
    sets: ParameterSets,
    /// What libx264 calls the profile the recording is in.
    profile: &'static str,
    /// A parameter set number the recording does not use.
    free_id: u32,
    fps: Rational,
    width: u32,
    height: u32,
    primaries: color::Primaries,
    transfer: color::TransferCharacteristic,
    space: color::Space,
    range: color::Range,
}

impl Recording {
    /// `None` when its frames cannot stand next to newly encoded ones.
    fn read(source: &Path, cancel: &AtomicBool) -> Result<Option<Self>> {
        let mut input = format::input(source).with_context(|| format!("open {}", source.display()))?;
        let Some(stream) = input.streams().best(media::Type::Video) else {
            return Ok(None);
        };
        let (index, base, fps) = (stream.index(), stream.time_base(), stream.avg_frame_rate());
        let parameters = stream.parameters();
        if parameters.id() != codec::Id::H264 {
            return Ok(None);
        }
        let header = extradata(&parameters).to_vec();
        let decoder = codec::context::Context::from_parameters(parameters)?.decoder().video()?;
        // The `avcC` of an MP4, with four-byte lengths before each unit.
        if header.first() != Some(&1) || header.get(4).is_none_or(|b| b & 3 != 3) {
            return Ok(None);
        }
        let (Some(units), Some(used)) = (avcc_nal_units(&header), h264_bitstream::parameter_sets(&header)) else {
            return Ok(None);
        };
        let mut sets = ParameterSets::default();
        units.into_iter().for_each(|unit| sets.push(unit));
        let profile = match header[1] {
            66 => "baseline",
            77 => "main",
            100 => "high",
            _ => return Ok(None),
        };
        let free_id = (1..32).find(|id| !used.sps.contains(id) && !used.pps.contains(id));
        let (width, height) = (decoder.width(), decoder.height());
        let (Some(free_id), true) = (free_id, sets.is_complete()) else {
            return Ok(None);
        };
        // Anything else would change on its way through the encoder.
        if decoder.format() != format::Pixel::YUV420P || width % 2 != 0 || height % 2 != 0 || width == 0 || height == 0 {
            return Ok(None);
        }

        let mut shots: Vec<Shot> = Vec::new();
        let mut seen = sets.clone();
        let mut checker = PacketChecker::new(&header);
        while let Some(packet) = next_packet(&mut input, index) {
            if cancel.load(Ordering::SeqCst) {
                bail!(CANCELLED);
            }
            let (Some(pts), Some(data)) = (packet.pts(), packet.data()) else {
                return Ok(None);
            };
            let Some(units) = length_nal_units(data, 4) else {
                return Ok(None);
            };
            let at_us = to_us(pts, base);
            let key = packet.is_key() && units.iter().any(|unit| unit[0] & 0x1f == NAL_IDR_SLICE);
            units.into_iter().for_each(|unit| seen.push(unit));
            // Frames shown in another order than they are stored, damaged
            // ones, and ones that bring a new header.
            if packet.dts() != Some(pts)
                || shots.last().is_some_and(|last| last.at_us >= at_us)
                || packet.is_corrupt()
                || checker.check(data).is_err()
                || seen != sets
            {
                return Ok(None);
            }
            shots.push(Shot { at_us, key });
        }
        if !shots.first().is_some_and(|shot| shot.key) {
            return Ok(None);
        }
        let fps = if fps.numerator() > 0 && fps.denominator() > 0 { fps } else { Rational(30, 1) };
        Ok(Some(Self {
            shots,
            sets,
            profile,
            free_id,
            fps,
            width,
            height,
            primaries: decoder.color_primaries(),
            transfer: decoder.color_transfer_characteristic(),
            space: decoder.color_space(),
            range: decoder.color_range(),
        }))
    }

    fn encoder(&self) -> Result<encoder::Video> {
        let codec = encoder::find_by_name("libx264").ok_or_else(|| anyhow!("no libx264 in this FFmpeg build"))?;
        let mut context = codec::context::Context::new_with_codec(codec);
        // As many threads as it likes.
        context.set_threading(codec::threading::Config::count(0));
        let mut video = context.encoder().video()?;
        video.set_flags(codec::Flags::GLOBAL_HEADER);
        video.set_width(self.width);
        video.set_height(self.height);
        video.set_format(format::Pixel::NV12);
        video.set_time_base(MICROSECONDS);
        video.set_frame_rate(Some(self.fps));
        video.set_gop(600);
        video.set_max_b_frames(0);
        video.set_colorspace(self.space);
        video.set_color_range(self.range);
        // SAFETY: plain fields of a context that is not open yet.
        unsafe {
            (*video.as_mut_ptr()).color_primaries = self.primaries.into();
            (*video.as_mut_ptr()).color_trc = self.transfer.into();
        }
        let mut options = Dictionary::new();
        options.set("preset", "veryfast");
        options.set("crf", "18");
        options.set("profile", self.profile);
        options.set("x264-params", &format!("sps-id={}", self.free_id));
        video.open_with(options).context("open the encoder for the frames around a cut")
    }
}

fn extradata(parameters: &codec::Parameters) -> &[u8] {
    // SAFETY: the buffer belongs to `parameters`, which outlives the slice.
    unsafe {
        let raw = parameters.as_ptr();
        match usize::try_from((*raw).extradata_size) {
            Ok(size) if size > 0 && !(*raw).extradata.is_null() => std::slice::from_raw_parts((*raw).extradata, size),
            _ => &[],
        }
    }
}

/// The file's `avcC`: the recording's parameter sets, then those of the
/// frames encoded here.
fn joined_header(recording: &ParameterSets, encoder: &[u8]) -> Option<Vec<u8>> {
    let added = avcc::from_annex_b(encoder).filter(ParameterSets::is_complete)?;
    let mut sets = recording.clone();
    added.sps.iter().chain(&added.pps).for_each(|unit| sets.push(unit));
    let mut header = avcc::avcc_payload(&sets)?;
    // The level a player prepares for covers both.
    header[3] = sets.sps.iter().map(|sps| sps[3]).max()?;
    Some(header)
}

/// The frames of the edited video, in order, each with its time.
struct Frames<'a> {
    recording: &'a Recording,
    header: Vec<u8>,
    /// What the encoder must say its header is, every time.
    encoder_header: Vec<u8>,
    pieces: std::iter::Peekable<std::vec::IntoIter<Piece>>,
    /// Decodes what gets encoded.
    pictures: Pictures,
    /// Reads what gets copied.
    input: format::context::Input,
    stream: usize,
    base: Rational,
    /// How many of the recording's frames were read, and the last of them.
    read: usize,
    last: Option<Packet>,
    ready: VecDeque<(Packet, i64)>,
    copying: Option<(usize, std::vec::IntoIter<i64>)>,
}

impl Frames<'_> {
    fn next(&mut self, cancel: &AtomicBool) -> Result<Option<(Packet, i64)>> {
        loop {
            if let Some(ready) = self.ready.pop_front() {
                return Ok(Some(ready));
            }
            if let Some((number, times)) = self.copying.as_mut() {
                if let Some(at) = times.next() {
                    let wanted = *number;
                    *number += 1;
                    return Ok(Some((self.copy(wanted)?, at)));
                }
                self.copying = None;
            }
            match self.pieces.next() {
                None => return Ok(None),
                Some(Piece::Copy { first, times }) => self.copying = Some((first, times.into_iter())),
                Some(Piece::Encode { times, .. }) => {
                    let encoded = self.encode(&times, cancel)?;
                    let mut join: Vec<Packet> = encoded.iter().take(TESTED_FRAMES).cloned().collect();
                    if let Some(Piece::Copy { first, .. }) = self.pieces.peek() {
                        let first = *first;
                        join.push(self.copy(first)?);
                    }
                    let shown = round_trip_decode(&self.header, &join, None).context("test a join")?;
                    ensure!(shown as usize == join.len(), "a join shows {shown} of {} frames", join.len());
                    self.ready.extend(encoded.into_iter().zip(times));
                }
            }
        }
    }

    /// Frame `number` of the recording. Only ever the last one again, or one
    /// further on.
    fn copy(&mut self, number: usize) -> Result<Packet> {
        while self.read <= number {
            let packet = next_packet(&mut self.input, self.stream).ok_or_else(|| anyhow!("the recording got shorter"))?;
            let at = packet.pts().map(|pts| to_us(pts, self.base));
            ensure!(at == self.recording.shots.get(self.read).map(|shot| shot.at_us), "the recording changed");
            self.read += 1;
            self.last = Some(packet);
        }
        ensure!(self.read == number + 1, "frame {number} was passed already");
        self.last.clone().ok_or_else(|| anyhow!("no frame to copy"))
    }

    /// The next part to encode, as the MP4 stores it.
    fn encode(&mut self, times: &[i64], cancel: &AtomicBool) -> Result<Vec<Packet>> {
        let mut encoder = self.recording.encoder()?;
        ensure!(encoder_extradata(&encoder) == self.encoder_header, "the encoder's header changed");
        let mut out = Vec::with_capacity(times.len());
        let mut drain = |encoder: &mut encoder::Video| -> Result<()> {
            let mut packet = Packet::empty();
            while encoder.receive_packet(&mut packet).is_ok() {
                ensure!(packet.pts() == times.get(out.len()).copied(), "an encoded frame is not in its place");
                let mut data = Vec::with_capacity(packet.size() + 16);
                for unit in avcc::annex_b_nal_units(packet.data().unwrap_or_default()) {
                    data.extend_from_slice(&u32::try_from(unit.len())?.to_be_bytes());
                    data.extend_from_slice(unit);
                }
                let mut stored = Packet::copy(&data);
                stored.set_flags(packet.flags());
                out.push(stored);
            }
            Ok(())
        };
        let mut first = None;
        for at in times {
            if cancel.load(Ordering::SeqCst) {
                bail!(CANCELLED);
            }
            let mut picture = self.pictures.next()?.ok_or_else(|| anyhow!("a frame could not be read"))?;
            // Its place in this part, so that a frame the decoder had to
            // leave out is noticed.
            let place = picture.pts().unwrap_or(0);
            ensure!(place - *first.get_or_insert(place) == at - times[0], "a frame of the recording is missing");
            picture.set_pts(Some(*at));
            encoder.send_frame(&picture).context("encode a frame")?;
            drain(&mut encoder)?;
        }
        encoder.send_eof().context("finish a part")?;
        drain(&mut encoder)?;
        ensure!(out.len() == times.len(), "{} frames encoded of {}", out.len(), times.len());
        ensure!(out.first().is_some_and(Packet::is_key), "an encoded part does not start with a keyframe");
        Ok(out)
    }
}

/// `render::render` for an edit that draws nothing into the picture.
/// `Ok(false)` when this recording or these cuts are not suited to it.
pub(super) fn render(
    source: &Path,
    output: &Path,
    plan: &Plan,
    music: Option<&Bed>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<bool> {
    let Some(recording) = Recording::read(source, cancel)? else {
        return Ok(false);
    };
    let kept: Vec<(i64, i64)> = plan.kept.iter().map(span_us).collect();
    let Some(pieces) = pieces(&recording.shots, &kept) else {
        return Ok(false);
    };
    let total_us = plan.edited_ms() as i64 * 1000;
    let encoder_header = encoder_extradata(&recording.encoder()?).to_vec();
    let header = joined_header(&recording.sets, &encoder_header).ok_or_else(|| anyhow!("no header for both"))?;
    let parts = pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Encode { part, .. } => Some(*part),
            Piece::Copy { .. } => None,
        })
        .collect();
    let keys = recording.shots.iter().filter(|shot| shot.key).map(|shot| shot.at_us).collect();
    let input = format::input(source).with_context(|| format!("open {}", source.display()))?;
    let stream = input.streams().best(media::Type::Video).ok_or_else(|| anyhow!("no video"))?;

    let path = output.to_str().ok_or_else(|| anyhow!("the edit's path is not valid UTF-8"))?;
    let mut file = format::output_as(path, "mp4").context("open the edited video")?;
    let mut track = file.add_stream(encoder::find(codec::Id::H264))?;
    let video_index = track.index();
    track.set_time_base(MICROSECONDS);
    track.set_avg_frame_rate(recording.fps);
    track.set_parameters(stream.parameters());
    set_stream_extradata(&mut track, &header)?;
    // SAFETY: a field of this stream's own parameters; the MP4 writer picks
    // the tag.
    unsafe { (*(*track.as_mut_ptr()).codecpar).codec_tag = 0 };
    let (sound_codec, sound_encoder) = open_audio_encoder(true)?;
    let mut track = file.add_stream(sound_codec)?;
    let sound_index = track.index();
    track.set_time_base(SAMPLES);
    track.set_parameters(&sound_encoder);
    write_fragmented_header(&mut file)?;
    let base = file.stream(video_index).ok_or_else(|| anyhow!("no video track"))?.time_base();
    let sound_base = file.stream(sound_index).ok_or_else(|| anyhow!("no sound track"))?.time_base();

    let mut frames = Frames {
        recording: &recording,
        header,
        encoder_header,
        pieces: pieces.into_iter().peekable(),
        pictures: Pictures::open_with_keys(source, parts, keys)?,
        stream: stream.index(),
        base: stream.time_base(),
        input,
        read: 0,
        last: None,
        ready: VecDeque::new(),
        copying: None,
    };
    let to_samples = |us: i64| us * i64::from(SOUND_RATE) / 1_000_000;
    let mut sound = SoundPackets::new(Track::open(source, plan, music)?, to_samples(total_us));
    let mut picture = frames.next(cancel)?;
    let mut heard = sound.next(cancel)?;
    let mut written = Vec::new();
    while picture.is_some() || heard.is_some() {
        if cancel.load(Ordering::SeqCst) {
            bail!(CANCELLED);
        }
        let sound_at = heard.as_ref().map(|(_, at)| *at);
        if sound_at.is_none_or(|sound| picture.as_ref().is_some_and(|(_, at)| to_samples(*at) <= sound)) {
            if let Some((mut packet, at)) = picture.take() {
                picture = frames.next(cancel)?;
                // A frame stays until the next one, and the last until the
                // end, however long it was on screen in the recording.
                let until = picture.as_ref().map_or(total_us, |(_, next)| *next);
                packet.set_stream(video_index);
                packet.set_position(-1);
                packet.set_pts(Some(at));
                packet.set_dts(Some(at));
                packet.set_duration(until - at);
                packet.rescale_ts(MICROSECONDS, base);
                packet.write_interleaved(&mut file).context("write a frame")?;
                written.push(at);
                progress((at as f64 / total_us as f64).min(1.0));
            }
        } else {
            if let Some((mut packet, at)) = heard.take() {
                packet.set_stream(sound_index);
                packet.set_pts(Some(at));
                packet.set_dts(Some(at));
                packet.rescale_ts(SAMPLES, sound_base);
                packet.write_interleaved(&mut file).context("write the sound")?;
            }
            heard = sound.next(cancel)?;
        }
    }
    write_fragmented_trailer(&mut file)?;
    drop(file);
    #[cfg(target_os = "linux")]
    crate::encoder::write_movie_duration(output, plan.edited_ms());
    check(output, &written)?;
    progress(1.0);
    Ok(true)
}

/// The finished file holds these frames at these times.
fn check(output: &Path, times: &[i64]) -> Result<()> {
    let mut input = format::input(output).context("open the finished edit")?;
    let stream = input.streams().best(media::Type::Video).ok_or_else(|| anyhow!("no video in the edit"))?;
    let (index, base) = (stream.index(), stream.time_base());
    let mut found: Vec<i64> = Vec::with_capacity(times.len());
    while let Some(packet) = next_packet(&mut input, index) {
        let at = packet.pts().ok_or_else(|| anyhow!("a frame without a time"))?;
        found.push(to_us(at, base));
    }
    ensure!(found.len() == times.len(), "{} frames in the edit, {} planned", found.len(), times.len());
    // Sound and picture start late by the sound encoder's first samples, and
    // the MP4 writer lets the first picture fill that gap, as in a recording.
    let late = found.get(1).zip(times.get(1)).map_or(0, |(found, planned)| found - planned);
    ensure!((0..=MAX_LATE_US).contains(&late), "the edit starts {late} us late");
    ensure!(found.first().is_some_and(|first| (0..=late).contains(first)), "the edit does not start at once");
    let off = found.iter().zip(times).skip(1).map(|(found, planned)| (found - late - planned).abs()).max().unwrap_or(0);
    ensure!(off <= 1_000, "a frame is {off} us off");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten frames a second, a keyframe every two.
    fn steady(seconds: i64) -> Vec<Shot> {
        (0..seconds * 10).map(|n| Shot { at_us: n * 100_000, key: n % 20 == 0 }).collect()
    }

    fn ms(spans: &[(i64, i64)]) -> Vec<(i64, i64)> {
        spans.iter().map(|(start, end)| (start * 1000, end * 1000)).collect()
    }

    #[test]
    fn from_a_cut_to_the_next_keyframe_is_encoded_and_the_rest_copied() {
        let plan = pieces(&steady(20), &ms(&[(3_050, 9_000)])).unwrap();
        let [Piece::Encode { part, times }, Piece::Copy { first, times: copied }, Piece::Encode { part: again, .. }] = &plan[..]
        else {
            panic!("{plan:?}");
        };
        // The picture at 3.05 s is the frame from 3.0 s.
        assert_eq!((*part, times.len(), times[0], times[1]), ((3_050_000, 4_000_000), 10, 0, 50_000));
        assert_eq!((*first, copied.len(), copied[0]), (40, 50, 950_000));
        assert_eq!(*again, (8_967_000, 9_000_000), "the last picture once more");
    }

    #[test]
    fn a_part_that_starts_on_a_keyframe_is_only_copied() {
        // The second starts while the keyframe from 6 s is still on screen.
        let plan = pieces(&steady(20), &ms(&[(0, 3_000), (6_040, 8_000)])).unwrap();
        let [Piece::Copy { first: 0, .. }, Piece::Copy { first: 60, times }, Piece::Encode { .. }] = &plan[..] else {
            panic!("{plan:?}");
        };
        assert_eq!(times[..2], [3_000_000, 3_060_000]);
    }

    #[test]
    fn a_still_part_shows_what_was_on_screen() {
        let shots = [(0, true), (500_000, false), (9_000_000, true), (9_100_000, false)].map(|(at_us, key)| Shot { at_us, key });
        let plan = pieces(&shots, &ms(&[(0, 1_000), (3_000, 3_500), (9_000, 12_000)])).unwrap();
        assert_eq!(plan[1], Piece::Encode { part: (3_000_000, 3_500_000), times: vec![1_000_000] });
        assert_eq!(plan[2], Piece::Copy { first: 2, times: vec![1_500_000, 1_600_000] });
        assert_eq!(plan[3], Piece::Encode { part: (11_967_000, 12_000_000), times: vec![4_467_000] });
    }

    #[test]
    fn many_short_parts_are_encoded_whole() {
        let kept: Vec<_> = (0..10).map(|n| (n * 2_000 + 100, n * 2_000 + 1_900)).collect();
        assert!(pieces(&steady(20), &ms(&kept)).is_none());
    }
}
