//! The sound of an edited video, encoded on every core. Once the picture is
//! copied, the sound is nearly all the work that is left, and FFmpeg's AAC
//! encoder uses one core.
//!
//! The sound is encoded in stretches side by side, each a little longer than
//! its share. An AAC frame is decoded together with the one before it, which
//! only works when both were made for the same window. So one stretch takes
//! over from the other at a frame where the two encoders, which heard the same
//! sound there, chose the same window.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, bail, ensure, Context, Result};
use ffmpeg::{encoder, format, frame, ChannelLayout, Packet};

use super::music::Track;
use super::render::{CANCELLED, SOUND_RATE};
use crate::encoder::open_audio_encoder;

/// Samples in an AAC frame.
const FRAME: i64 = 1024;
/// How many frames one stretch gives: about ten seconds.
const STRETCH: i64 = 480;
/// How many frames before its share an encoder starts, to settle in.
const WARM_UP: i64 = 16;
/// How many frames after its share it goes on, to find where to hand over.
const HAND_OVER: i64 = 16;
const MOST_THREADS: usize = 8;

/// The sound's packets in order, with their times in samples.
pub(super) struct SoundPackets<'a> {
    sound: Option<Track<'a>>,
    /// The sound from sample `from` on.
    samples: [VecDeque<f32>; 2],
    from: i64,
    /// How many samples there are in all; silent where there is no sound.
    total: i64,
    /// The first frame of the next stretch.
    next_frame: i64,
    threads: usize,
    ready: VecDeque<(Packet, i64)>,
    /// What the last stretch has after its share.
    after: Vec<(Packet, i64)>,
}

impl<'a> SoundPackets<'a> {
    pub(super) fn new(sound: Option<Track<'a>>, total: i64) -> Self {
        let threads = std::thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS);
        Self {
            sound,
            samples: Default::default(),
            from: 0,
            total,
            next_frame: 0,
            threads,
            ready: VecDeque::new(),
            after: Vec::new(),
        }
    }

    pub(super) fn next(&mut self, cancel: &AtomicBool) -> Result<Option<(Packet, i64)>> {
        while self.ready.is_empty() && self.next_frame * FRAME < self.total {
            if cancel.load(Ordering::SeqCst) {
                bail!(CANCELLED);
            }
            self.encode_more()?;
        }
        Ok(self.ready.pop_front())
    }

    /// One stretch on each thread.
    fn encode_more(&mut self) -> Result<()> {
        let mut stretches = Vec::new();
        while stretches.len() < self.threads && self.next_frame * FRAME < self.total {
            let from = (self.next_frame - WARM_UP).max(0) * FRAME;
            let to = ((self.next_frame + STRETCH + HAND_OVER) * FRAME).min(self.total);
            stretches.push((self.next_frame, from, self.stretch(from, to)?));
            self.next_frame += STRETCH;
        }
        let encoded: Vec<Result<Vec<(Packet, i64)>>> = std::thread::scope(|scope| {
            let threads: Vec<_> = stretches
                .iter()
                .map(|(_, from, samples)| scope.spawn(move || encode(samples, *from)))
                .collect();
            threads.into_iter().map(|t| t.join().unwrap_or_else(|_| Err(anyhow!("the sound encoder stopped")))).collect()
        });
        for ((first, ..), packets) in stretches.iter().zip(encoded) {
            let last = first + STRETCH;
            let packets = packets?;
            let start = if *first == 0 { i64::MIN } else { hand_over(&self.after, &packets, first * FRAME)? };
            self.ready.extend(std::mem::take(&mut self.after).into_iter().filter(|(_, at)| *at < start));
            let mut packets: Vec<_> = packets.into_iter().filter(|(_, at)| *at >= start).collect();
            // The last one has no other to hand over to.
            if last * FRAME < self.total {
                self.after = packets.split_off(packets.partition_point(|(_, at)| *at < last * FRAME));
                // The frame before is needed to compare.
                self.after.splice(0..0, packets.pop());
            }
            self.ready.extend(packets);
        }
        Ok(())
    }

    /// Samples `from` up to `to`. What is before `from` is not needed again.
    fn stretch(&mut self, from: i64, to: i64) -> Result<[Vec<f32>; 2]> {
        while self.from + (self.samples[0].len() as i64) < to {
            let end = self.from + self.samples[0].len() as i64;
            let Some(block) = self.sound.as_mut().map_or(Ok(None), Track::next)? else {
                self.samples.iter_mut().for_each(|channel| channel.resize((to - self.from) as usize, 0.0));
                break;
            };
            let at = block.pts().unwrap_or(end);
            // Silence where the recording has no sound.
            let silence = usize::try_from(at - end).unwrap_or(0);
            let known = usize::try_from(end - at).unwrap_or(0).min(block.samples());
            for (channel, kept) in self.samples.iter_mut().enumerate() {
                kept.extend(std::iter::repeat_n(0.0, silence));
                kept.extend(&block.plane::<f32>(channel)[known..block.samples()]);
            }
        }
        let drop = usize::try_from(from - self.from).unwrap_or(0);
        self.from += drop as i64;
        Ok(self.samples.each_mut().map(|channel| {
            channel.drain(..drop.min(channel.len()));
            channel.iter().take((to - from) as usize).copied().collect()
        }))
    }
}

fn encode(samples: &[Vec<f32>; 2], from: i64) -> Result<Vec<(Packet, i64)>> {
    fn drain(encoder: &mut encoder::Audio, from: i64, out: &mut Vec<(Packet, i64)>) -> Result<()> {
        let mut packet = Packet::empty();
        while encoder.receive_packet(&mut packet).is_ok() {
            let at = packet.pts().ok_or_else(|| anyhow!("sound without a time"))?;
            out.push((packet, from + at));
            packet = Packet::empty();
        }
        Ok(())
    }
    let (_, mut encoder) = open_audio_encoder(true)?;
    ensure!(i64::from(encoder.frame_size()) == FRAME, "the sound encoder's frames are not {FRAME} long");
    let mut out = Vec::new();
    let mut at = 0;
    while at < samples[0].len() {
        let count = (samples[0].len() - at).min(FRAME as usize);
        let mut block = frame::Audio::new(format::Sample::F32(format::sample::Type::Planar), count, ChannelLayout::STEREO);
        block.set_rate(SOUND_RATE);
        block.set_pts(Some(at as i64));
        for (channel, source) in samples.iter().enumerate() {
            block.plane_mut::<f32>(channel)[..count].copy_from_slice(&source[at..at + count]);
        }
        encoder.send_frame(&block).context("encode the sound")?;
        drain(&mut encoder, from, &mut out)?;
        at += count;
    }
    encoder.send_eof().context("finish the sound")?;
    drain(&mut encoder, from, &mut out)?;
    Ok(out)
}

/// The window an AAC frame was made for, when both channels share it: the
/// first bits of a channel pair (ISO/IEC 14496-3, 4.4.2.1 and 4.4.2.7).
fn window(packet: &Packet) -> Option<u8> {
    const CHANNEL_PAIR: u8 = 1;
    let data = packet.data()?;
    let (&first, &second) = (data.first()?, data.get(1)?);
    let common = first & 1 == 1;
    // After one reserved bit: which kind of window, and its shape.
    (first >> 5 == CHANNEL_PAIR && common).then_some((second >> 4) & 0b111)
}

/// The time of the first frame to take from `new`, at `from` or soon after.
fn hand_over(old: &[(Packet, i64)], new: &[(Packet, i64)], from: i64) -> Result<i64> {
    let window_at = |packets: &[(Packet, i64)], at: i64| packets.iter().find(|(_, t)| *t == at).and_then(|(p, _)| window(p));
    // The old one's last frames are made without what comes next.
    (0..HAND_OVER - 4)
        .map(|n| from + n * FRAME)
        .find(|at| {
            let before = window_at(new, at - FRAME);
            before.is_some() && before == window_at(old, at - FRAME) && new.iter().any(|(_, t)| t == at)
        })
        .ok_or_else(|| anyhow!("no frame where one stretch of sound can follow the other"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something with every pitch, loud and quiet parts and sudden starts.
    fn noise(count: usize) -> [Vec<f32>; 2] {
        let mut seed = 1_u32;
        let mut low = 0.0_f32;
        let one: Vec<f32> = (0..count)
            .map(|n| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                low = low * 0.8 + (seed >> 8) as f32 / 8_388_608.0 - 1.0;
                let loud = if n % 14_000 < 5_000 { 0.1 } else { 0.004 };
                low * loud + (n as f32 * 0.03).sin() * 0.1
            })
            .collect();
        [one.iter().map(|s| s * 0.7).collect(), one]
    }

    fn decoded(packets: &[(Packet, i64)]) -> Vec<f32> {
        let (_, encoder) = open_audio_encoder(true).unwrap();
        let mut decoder =
            ffmpeg::codec::context::Context::from_parameters(ffmpeg::codec::Parameters::from(&encoder)).unwrap().decoder().audio().unwrap();
        let mut out = Vec::new();
        for (packet, _) in packets {
            decoder.send_packet(packet).unwrap();
            let mut block = frame::Audio::empty();
            while decoder.receive_frame(&mut block).is_ok() {
                out.extend_from_slice(&block.plane::<f32>(1)[..block.samples()]);
            }
        }
        out
    }

    #[test]
    fn stretches_join_without_a_trace() {
        crate::encoder::Mp4Encoder::init_global();
        let samples = noise((STRETCH * FRAME * 3) as usize + 700);
        let total = samples[0].len() as i64;
        let mut packets = SoundPackets::new(None, total);
        packets.threads = 2;
        packets.samples = samples.clone().map(VecDeque::from);
        let go = AtomicBool::new(false);
        let joined: Vec<_> = std::iter::from_fn(|| packets.next(&go).unwrap()).collect();
        let whole = encode(&samples, 0).unwrap();
        assert_eq!(joined.iter().map(|(_, at)| *at).collect::<Vec<_>>(), whole.iter().map(|(_, at)| *at).collect::<Vec<_>>());

        // How far each frame is from the original, joined and in one go.
        let (joined, whole) = (decoded(&joined), decoded(&whole));
        let off = |sound: &[f32], n: usize| -> f32 {
            let at = n * FRAME as usize;
            // Frame 0 holds what the encoder starts with.
            let (ours, theirs) = (&sound[at + FRAME as usize..][..FRAME as usize], &samples[1][at..][..FRAME as usize]);
            ours.iter().zip(theirs).map(|(a, b)| (a - b).powi(2)).sum::<f32>()
        };
        for stretch in 1..3 {
            for n in stretch * STRETCH as usize - 4..stretch * STRETCH as usize + 16 {
                assert!(off(&joined, n) <= off(&whole, n) * 4.0 + 1e-6, "frame {n}: {} against {}", off(&joined, n), off(&whole, n));
            }
        }
    }

    #[test]
    fn a_stretch_of_a_few_samples_joins_too() {
        crate::encoder::Mp4Encoder::init_global();
        let go = AtomicBool::new(false);
        for more in [-1, 0, 1, 1_024, 3_000] {
            let samples = noise((STRETCH * FRAME + more) as usize);
            let mut packets = SoundPackets::new(None, samples[0].len() as i64);
            packets.samples = samples.clone().map(VecDeque::from);
            let joined: Vec<_> = std::iter::from_fn(|| packets.next(&go).unwrap()).map(|(_, at)| at).collect();
            let whole: Vec<_> = encode(&samples, 0).unwrap().iter().map(|(_, at)| *at).collect();
            assert_eq!(joined, whole, "{more}");
        }
    }

    #[test]
    fn no_sound_at_all_is_silence_of_the_right_length() {
        crate::encoder::Mp4Encoder::init_global();
        let mut packets = SoundPackets::new(None, 100_000);
        let go = AtomicBool::new(false);
        let all: Vec<_> = std::iter::from_fn(|| packets.next(&go).unwrap()).collect();
        assert_eq!(all.first().unwrap().1, -FRAME);
        assert!(all.last().unwrap().1 + 2 * FRAME >= 100_000);
        assert!(decoded(&all).iter().all(|sample| sample.abs() < 1e-4));
    }
}
