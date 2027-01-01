//! Music under an edit: the person's own file, quieter while somebody speaks,
//! fading in at the start and out at the end.
//!
//! `prepare` makes a copy of the file at one loudness, beside the recordings.
//! The edit screen plays that copy and `Bed` mixes it into the saved video.
//! Both go by the same `Volume`, so the preview sounds like the result.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, bail, Context, Result};
use ffmpeg::{format, frame, ChannelLayout, Packet, Rational};
use serde::{Deserialize, Serialize};

use super::plan::{Plan, Span};
use super::render::{Sound, SoundReader, CANCELLED, SOUND_RATE};
use super::sound::Heard;
use crate::encoder::{open_audio_encoder, Mp4Encoder};

/// Beside the recordings. No `status.json`, so the library does not list it,
/// and no dot in front, because the webview may not play from such a folder.
const FOLDER: &str = "edit-music";
/// A copy is made in seconds, so an old one is not worth its space.
const KEEP_COPIES: std::time::Duration = std::time::Duration::from_secs(3 * 24 * 60 * 60);
/// What a file dialog offers. FFmpeg reads more.
pub(super) const KINDS: [&str; 9] = ["mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "aif", "aiff"];

/// How loud every copy is, on average.
const LOUDNESS_DB: f32 = -20.0;
/// More than this makes noise loud.
const MOST_GAIN_DB: f32 = 20.0;
/// Longer music is cut here, shorter music starts again.
const LONGEST_S: i64 = 20 * 60;
const SHORTEST_MS: u64 = 1_000;

/// The music against the voice, while somebody speaks and while nobody does.
const UNDER_VOICE_DB: f32 = -20.0;
const BETWEEN_VOICES_DB: f32 = -10.0;
/// Quieter than this is not heard, louder is not in the background.
const QUIETEST_DB: f32 = -46.0;
/// In a recording where nobody speaks, the music is all there is.
const ALONE_DB: f32 = -20.0;
/// A pause shorter than this does not bring the music back up.
const SHORT_PAUSE_MS: u64 = 1_500;
/// The music goes down before the first word and comes up slowly.
const DOWN_MS: f64 = 400.0;
const UP_MS: f64 = 900.0;
const FADE_IN_MS: f64 = 800.0;
const FADE_OUT_MS: f64 = 2_500.0;
/// Where the music starts again.
const AGAIN_MS: f64 = 300.0;
const STEP_MS: f64 = 50.0;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(crate) struct Music {
    /// The prepared copy. Not kept in `edit.json`.
    #[serde(default, skip_serializing_if = "is_empty")]
    pub path: PathBuf,
    /// Of the person's file, for them to know it by.
    pub name: String,
}

fn is_empty(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

/// Whether `path` is a copy that `prepare` made in `root`.
pub(super) fn is_prepared(root: &Path, path: &Path) -> bool {
    path.parent().is_some_and(|parent| parent == root.join(FOLDER)) && path.is_file()
}

/// Copies the music out of any sound or video file, at `LOUDNESS_DB`.
pub(super) fn prepare(source: &Path, root: &Path, cancel: &AtomicBool) -> Result<Music> {
    let unreadable = || crate::i18n::t("errors.editMusicUnreadable");
    if !source.is_file() {
        bail!(crate::i18n::t("errors.editMusicUnreadable"));
    }
    let gain = 10_f32.powf(gain_db(source, cancel).map_err(|error| told(&error, unreadable()))? / 20.0);
    let folder = root.join(FOLDER);
    std::fs::create_dir_all(&folder).context("create the folder for the music")?;
    remove_old(&folder);
    let path = folder.join(format!("{}.m4a", uuid::Uuid::new_v4()));
    if let Err(error) = copy(source, &path, gain, cancel) {
        let _ = std::fs::remove_file(&path);
        return Err(told(&error, unreadable()));
    }
    let name: String = source.file_stem().unwrap_or_default().to_string_lossy().chars().filter(|c| !c.is_control()).take(80).collect();
    Ok(Music { path, name })
}

fn told(error: &anyhow::Error, unreadable: String) -> anyhow::Error {
    if error.to_string() == CANCELLED {
        return anyhow!(CANCELLED);
    }
    tracing::info!("could not read a music file: {error:#}");
    anyhow!(unreadable)
}

fn remove_old(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP_COPIES));
        if old && entry.path().extension().is_some_and(|e| e == "m4a") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The blocks of a sound file, up to `LONGEST_S`.
fn read(source: &Path, cancel: &AtomicBool, mut each: impl FnMut(&frame::Audio) -> Result<()>) -> Result<()> {
    let mut reader = SoundReader::open(source, SOUND_RATE, ChannelLayout::STEREO)?.ok_or_else(|| anyhow!("no sound in it"))?;
    let mut read = 0;
    while let Some((_, block)) = reader.next()? {
        if cancel.load(Ordering::SeqCst) {
            bail!(CANCELLED);
        }
        each(&block)?;
        read += block.samples() as i64;
        if read >= LONGEST_S * i64::from(SOUND_RATE) {
            break;
        }
    }
    if read < i64::from(SOUND_RATE) * SHORTEST_MS as i64 / 1000 {
        bail!("only {read} samples");
    }
    Ok(())
}

/// What makes a file `LOUDNESS_DB` loud. Its quiet parts do not count.
fn gain_db(source: &Path, cancel: &AtomicBool) -> Result<f32> {
    const GATE_DB: f64 = 25.0;
    let (mut powers, mut peak) = (Vec::new(), 0.0_f32);
    read(source, cancel, |block| {
        let mut sum = 0.0;
        for channel in 0..2 {
            for sample in &block.plane::<f32>(channel)[..block.samples()] {
                let sample = if sample.is_finite() { *sample } else { 0.0 };
                sum += f64::from(sample * sample);
                peak = peak.max(sample.abs());
            }
        }
        powers.push(sum / (2 * block.samples().max(1)) as f64);
        Ok(())
    })?;
    let loudest = powers.iter().copied().fold(0.0, f64::max);
    if loudest < 1e-9 {
        bail!("it is silent");
    }
    let gate = loudest / 10_f64.powf(GATE_DB / 10.0);
    powers.retain(|power| *power >= gate);
    let level = 10.0 * (powers.iter().sum::<f64>() / powers.len() as f64).log10();
    // Never past full scale.
    let room = -20.0 * peak.max(1e-6).log10();
    Ok((LOUDNESS_DB - level as f32).min(room).min(MOST_GAIN_DB))
}

fn copy(source: &Path, output: &Path, gain: f32, cancel: &AtomicBool) -> Result<()> {
    const FRAME: usize = 1024;
    let samples = Rational(1, SOUND_RATE as i32);
    let mut file = format::output_as(output.to_str().ok_or_else(|| anyhow!("the path is not valid UTF-8"))?, "mp4")?;
    let (codec, mut encoder) = open_audio_encoder(true)?;
    let mut track = file.add_stream(codec)?;
    track.set_time_base(samples);
    track.set_parameters(&encoder);
    file.write_header()?;
    let base = file.stream(0).ok_or_else(|| anyhow!("no track"))?.time_base();
    let mut drain = |encoder: &mut ffmpeg::encoder::Audio| -> Result<()> {
        let mut packet = Packet::empty();
        while encoder.receive_packet(&mut packet).is_ok() {
            packet.set_stream(0);
            packet.rescale_ts(samples, base);
            packet.write_interleaved(&mut file)?;
        }
        Ok(())
    };
    let mut waiting = [Vec::new(), Vec::new()];
    let mut at = 0;
    let mut send = |waiting: &mut [Vec<f32>; 2], count: usize| -> Result<()> {
        let mut block = frame::Audio::new(format::Sample::F32(format::sample::Type::Planar), count, ChannelLayout::STEREO);
        block.set_rate(SOUND_RATE);
        block.set_pts(Some(at));
        for (channel, kept) in waiting.iter_mut().enumerate() {
            block.plane_mut::<f32>(channel)[..count].copy_from_slice(&kept[..count]);
            kept.drain(..count);
        }
        at += count as i64;
        encoder.send_frame(&block)?;
        drain(&mut encoder)
    };
    read(source, cancel, |block| {
        for (channel, kept) in waiting.iter_mut().enumerate() {
            kept.extend(block.plane::<f32>(channel)[..block.samples()].iter().map(|s| if s.is_finite() { s * gain } else { 0.0 }));
        }
        while waiting[0].len() >= FRAME {
            send(&mut waiting, FRAME)?;
        }
        Ok(())
    })?;
    if !waiting[0].is_empty() {
        let count = waiting[0].len();
        send(&mut waiting, count)?;
    }
    encoder.send_eof()?;
    drain(&mut encoder)?;
    file.write_trailer()?;
    Ok(())
}

/// How long a prepared copy is, in samples.
fn length(path: &Path) -> Result<i64> {
    Mp4Encoder::init_global();
    let input = format::input(path).context("open the music")?;
    let length = input.duration() * i64::from(SOUND_RATE) / 1_000_000;
    if length < i64::from(SOUND_RATE) / 2 {
        bail!("the music is empty");
    }
    Ok(length)
}

pub(super) fn length_ms(path: &Path) -> Result<f64> {
    Ok(length(path)? as f64 * 1000.0 / f64::from(SOUND_RATE))
}

/// How loud the copy plays at each point of the edited video. Without the
/// fade where the copy starts again (`again`): on the edit screen that goes by
/// where its player is.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Volume(
    /// A time in milliseconds and a factor. In between it moves evenly.
    Vec<(f64, f32)>,
);

/// The fade around the place where the copy starts again. `at` is on the
/// edited video's clock, `into` in the copy. The edit screen does the same
/// (`againAt` in `localEdit.ts`).
fn again(at: f64, into: f64, music_ms: f64) -> f32 {
    if at <= AGAIN_MS {
        return 1.0;
    }
    (into.min(music_ms - into) / AGAIN_MS).clamp(0.0, 1.0) as f32
}

impl Volume {
    pub(super) fn new(heard: &Heard, plan: &Plan) -> Self {
        let (speech, voice_db) = heard.voice().unzip();
        let speech = spoken(&speech.unwrap_or_default(), &plan.kept);
        Self::with(&speech, voice_db, plan.edited_ms() as f64)
    }

    /// `speech` on the edited video's clock.
    fn with(speech: &[Span], voice_db: Option<f32>, total_ms: f64) -> Self {
        let factor = |db: f32| 10_f32.powf((db.clamp(QUIETEST_DB, LOUDNESS_DB) - LOUDNESS_DB) / 20.0);
        let (under, between) = match voice_db.filter(|_| !speech.is_empty()) {
            Some(voice) => (factor(voice + UNDER_VOICE_DB), factor(voice + BETWEEN_VOICES_DB)),
            None => (factor(ALONE_DB), factor(ALONE_DB)),
        };
        // A short video still has to be heard between its fades.
        let fades = (total_ms / (2.0 * (FADE_IN_MS + FADE_OUT_MS))).min(1.0);
        let part = |ms: f64, of: f64| (ms / of).clamp(0.0, 1.0) as f32;
        let mut next = 0;
        let mut at = |ms: f64| {
            while speech.get(next).is_some_and(|s| (s.end_ms as f64) + UP_MS < ms) {
                next += 1;
            }
            let quiet = speech[next..].iter().take(2).map(|s| {
                let (start, end) = (s.start_ms as f64, s.end_ms as f64);
                if ms < start { 1.0 - part(start - ms, DOWN_MS) } else { 1.0 - part(ms - end, UP_MS) }
            });
            let quiet = quiet.fold(0.0, f32::max);
            let factor = between + (under - between) * quiet;
            factor * part(ms, FADE_IN_MS * fades) * part(total_ms - ms, FADE_OUT_MS * fades)
        };
        let steps = (total_ms / STEP_MS).ceil().max(1.0) as usize;
        let mut points: Vec<(f64, f32)> = Vec::new();
        for n in 0..=steps {
            let ms = (n as f64 * STEP_MS).min(total_ms);
            let point = (ms, at(ms));
            // The middle one of three on a line says nothing.
            if let [.., a, b] = points[..] {
                let share = ((b.0 - a.0) / (point.0 - a.0).max(1e-6)) as f32;
                if (a.1 + (point.1 - a.1) * share - b.1).abs() < 0.001 {
                    points.pop();
                }
            }
            points.push(point);
        }
        Self(points)
    }

    /// The factor at `ms`. `from` remembers the place in the list.
    fn at(&self, ms: f64, from: &mut usize) -> f32 {
        while self.0.get(*from + 1).is_some_and(|next| next.0 <= ms) {
            *from += 1;
        }
        match (self.0.get(*from), self.0.get(*from + 1)) {
            (Some(a), Some(b)) => a.1 + (b.1 - a.1) * ((ms - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) as f32,
            (Some(a), None) => a.1,
            _ => 0.0,
        }
    }
}

/// When somebody speaks in the edited video, short pauses included.
fn spoken(speech: &[Span], kept: &[Span]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let mut before = 0;
    for part in kept {
        for run in speech.iter().filter(|run| run.overlap_ms(part) > 0) {
            let start_ms = before + run.start_ms.max(part.start_ms) - part.start_ms;
            let end_ms = before + run.end_ms.min(part.end_ms) - part.start_ms;
            match out.last_mut().filter(|last| start_ms <= last.end_ms + SHORT_PAUSE_MS) {
                Some(last) => last.end_ms = end_ms,
                None => out.push(Span { start_ms, end_ms }),
            }
        }
        before += part.len_ms();
    }
    out
}

/// The music to mix in: a prepared copy and its volume.
#[derive(Clone, Debug)]
pub(crate) struct Bed {
    pub path: PathBuf,
    pub volume: Volume,
}

/// The bed as samples, from the start again whenever it ends.
struct Playing {
    bed: Bed,
    reader: SoundReader,
    length: i64,
    /// How many samples this time through were given.
    played: i64,
    block: Option<(usize, frame::Audio)>,
    place: usize,
}

impl Playing {
    fn open(bed: Bed) -> Result<Self> {
        let length = length(&bed.path)?;
        let reader = Self::reader(&bed.path)?;
        Ok(Self { bed, reader, length, played: 0, block: None, place: 0 })
    }

    fn reader(path: &Path) -> Result<SoundReader> {
        SoundReader::open(path, SOUND_RATE, ChannelLayout::STEREO)?.ok_or_else(|| anyhow!("the music has no sound"))
    }

    /// The next sample of both channels, without its volume. The end of the
    /// file can come a few samples before `length`: silence until then.
    fn sample(&mut self) -> Result<[f32; 2]> {
        if self.played == self.length {
            self.reader = Self::reader(&self.bed.path)?;
            (self.played, self.block) = (0, None);
        }
        self.played += 1;
        if self.block.as_ref().is_none_or(|(at, block)| *at >= block.samples()) {
            self.block = self.reader.next()?.map(|(_, block)| (0, block));
        }
        let Some((at, block)) = self.block.as_mut() else { return Ok([0.0; 2]) };
        *at += 1;
        Ok([block.plane::<f32>(0)[*at - 1], block.plane::<f32>(1)[*at - 1]])
    }
}

/// The sound of the edited video, with the music in it.
pub(super) struct Track<'a> {
    voice: Option<Sound<'a>>,
    ahead: Option<frame::Audio>,
    music: Option<Playing>,
    at: i64,
    total: i64,
}

impl<'a> Track<'a> {
    /// `None` when there is nothing to hear.
    pub(super) fn open(source: &Path, plan: &'a Plan, bed: Option<&Bed>) -> Result<Option<Self>> {
        let voice = Sound::open(source, plan)?;
        let music = bed.cloned().map(Playing::open).transpose()?;
        if voice.is_none() && music.is_none() {
            return Ok(None);
        }
        let total = plan.edited_ms() as i64 * i64::from(SOUND_RATE) / 1000;
        Ok(Some(Self { voice, ahead: None, music, at: 0, total }))
    }

    pub(super) fn next(&mut self) -> Result<Option<frame::Audio>> {
        const BLOCK: i64 = 1024;
        let Some(music) = self.music.as_mut() else {
            return self.voice.as_mut().map_or(Ok(None), Sound::next);
        };
        let (from, to) = (self.at, (self.at + BLOCK).min(self.total));
        if to <= from {
            return Ok(None);
        }
        self.at = to;
        let count = (to - from) as usize;
        let mut mixed = [vec![0.0_f32; count], vec![0.0_f32; count]];
        let [left, right] = &mut mixed;
        for (i, (left, right)) in left.iter_mut().zip(right).enumerate() {
            let ms = (from + i as i64) as f64 * 1000.0 / f64::from(SOUND_RATE);
            let into = music.played as f64 * 1000.0 / f64::from(SOUND_RATE);
            let volume = music.bed.volume.at(ms, &mut music.place) * again(ms, into, music.length as f64 * 1000.0 / f64::from(SOUND_RATE));
            let sample = music.sample()?;
            (*left, *right) = (sample[0] * volume, sample[1] * volume);
        }
        loop {
            if self.ahead.is_none() {
                self.ahead = self.voice.as_mut().map_or(Ok(None), Sound::next)?;
            }
            let Some(voice) = self.ahead.as_ref() else { break };
            let start = voice.pts().unwrap_or(from);
            let end = start + voice.samples() as i64;
            for (channel, mixed) in mixed.iter_mut().enumerate() {
                for n in start.max(from)..end.min(to) {
                    mixed[(n - from) as usize] += voice.plane::<f32>(channel)[(n - start) as usize];
                }
            }
            if end > to {
                break;
            }
            self.ahead = None;
        }
        let mut out = frame::Audio::new(format::Sample::F32(format::sample::Type::Planar), count, ChannelLayout::STEREO);
        out.set_rate(SOUND_RATE);
        out.set_pts(Some(from));
        for (channel, mixed) in mixed.iter().enumerate() {
            for (out, sample) in out.plane_mut::<f32>(channel).iter_mut().zip(mixed) {
                *out = sample.clamp(-1.0, 1.0);
            }
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start_ms: u64, end_ms: u64) -> Span {
        Span { start_ms, end_ms }
    }

    fn volume_at(volume: &Volume, ms: f64) -> f32 {
        volume.at(ms, &mut 0)
    }

    #[test]
    fn the_music_goes_down_for_a_voice_and_fades_at_both_ends() {
        let volume = Volume::with(&[span(5_000, 10_000)], Some(-24.0), 30_000.0);
        let db = |ms: f64| 20.0 * volume_at(&volume, ms).log10() + LOUDNESS_DB;
        assert!((db(3_000.0) - -34.0).abs() < 0.3, "{}", db(3_000.0));
        assert!((db(5_100.0) - -44.0).abs() < 0.3, "{}", db(5_100.0));
        assert!((db(9_900.0) - -44.0).abs() < 0.3);
        assert!((db(12_000.0) - -34.0).abs() < 0.3);
        assert_eq!((volume_at(&volume, 0.0), volume_at(&volume, 30_000.0)), (0.0, 0.0));
        assert!(volume_at(&volume, 29_000.0) < volume_at(&volume, 27_000.0));
        assert!(volume.0.len() < 40, "{}", volume.0.len());
    }

    #[test]
    fn music_that_starts_again_fades_there() {
        assert_eq!((again(10_000.0, 0.0, 10_000.0), again(9_999.0, 9_999.9, 10_000.0) < 0.01), (0.0, true));
        assert_eq!((again(10_150.0, 150.0, 10_000.0), again(10_500.0, 500.0, 10_000.0)), (0.5, 1.0));
        assert_eq!(again(100.0, 100.0, 10_000.0), 1.0, "the start has its own fade");
        let volume = Volume::with(&[], None, 25_000.0);
        assert!((volume_at(&volume, 5_000.0) - 1.0).abs() < 0.01, "alone it plays as it is");
        // Shorter than the fades.
        assert!(volume_at(&Volume::with(&[], None, 1_200.0), 500.0) > 0.9);
    }

    #[test]
    fn a_voice_without_pauses_is_not_drowned() {
        let plan = Plan::new(&[], 20_000).unwrap();
        // Runs of speech are told by their pauses, and here is none.
        let sound = |loud: f32| Heard::new(&(0..20 * 16_000).map(|n| (n as f32 * 0.2).sin() * loud).collect::<Vec<_>>());
        let middle = |heard: &Heard| 20.0 * volume_at(&Volume::new(heard, &plan), 10_000.0).log10() + LOUDNESS_DB;
        let voice = sound(0.1);
        assert!(voice.speech.is_empty());
        assert!((middle(&voice) - -43.0).abs() < 0.5, "{}", middle(&voice));
        // The noise of a room, or nothing at all: the music plays as it is.
        assert!((middle(&sound(0.004)) - ALONE_DB).abs() < 0.1 && (middle(&sound(0.0)) - ALONE_DB).abs() < 0.1);
    }

    #[test]
    fn speech_moves_with_the_cuts() {
        let speech = [span(1_000, 2_000), span(2_500, 4_000), span(9_000, 12_000), span(20_000, 21_000)];
        assert_eq!(spoken(&speech, &[span(0, 30_000)]), [span(1_000, 4_000), span(9_000, 12_000), span(20_000, 21_000)]);
        // Without 3 to 10 seconds the last word before is beside the next.
        assert_eq!(spoken(&speech, &[span(0, 3_000), span(10_000, 30_000)]), [span(1_000, 5_000), span(13_000, 14_000)]);
        assert_eq!(spoken(&speech, &[span(5_000, 8_000)]), []);
    }
}
