//! What the Mac recording loop takes next, and what it does when it falls
//! behind.
//!
//! The loop reads the screen, the computer's sound and the microphone from
//! three bounded channels and encodes on the same task, so one slow frame
//! holds all three up. A take on Mac 1.1.102 (2026-12-10) went silent for 30 s
//! and its picture held still for up to 1.8 s at a time, with a healthy
//! upload. The loop gave each input an equal turn: once frames took longer
//! than they arrived there was always one waiting, so the microphone got one
//! turn per frame, about 20 a second against the 94 it needs. Its queue
//! filled, its audio reached the mixer more than 15 s late, and all of it was
//! dropped as stale. Repeating the last frame over every gap then made each
//! frame cost more, so the loop stayed behind.
//!
//! Sound goes first here, as it always has in the Windows and Linux loop. It
//! is cheap to take in and cannot be made up afterwards; a late frame only
//! holds the picture for a moment.
//!
//! No platform code, so the tests run on every host.

use tokio::sync::mpsc::Receiver;

/// Depth of the computer-sound queue, in 20 ms ScreenCaptureKit buffers:
/// about 5 s, like the microphone's. It was 8 (160 ms), so any encode call
/// longer than that cut the computer's sound.
pub const SYSTEM_AUDIO_CHANNEL_CAPACITY: usize = 256;

/// Waiting frames at which the loop counts as behind. One can be waiting in
/// ordinary jitter.
const BEHIND_FRAMES: usize = 2;

/// Whether to repeat the last frame over the gap before a new one. The file
/// has a variable frame rate, so a skipped repeat plays the same: the last
/// frame stays up until the next. While frames are waiting, the time is
/// better spent on them.
pub fn fills_frame_gap(waiting_frames: usize) -> bool {
    waiting_frames < BEHIND_FRAMES
}

/// The next thing to record. `None` inside means that input ended.
pub enum PumpInput<V, S, M> {
    Mic(Option<M>),
    SystemAudio(Option<S>),
    Video(Option<V>),
}

/// Waits for the next input, sound before picture. Dropping the future loses
/// nothing (`Receiver::recv` is cancel safe), so it can sit in a `select!`.
pub async fn next_pump_input<V, S, M>(
    video: &mut Receiver<V>,
    system_audio: &mut Option<Receiver<S>>,
    mic: &mut Option<Receiver<M>>,
) -> PumpInput<V, S, M> {
    tokio::select! {
        biased;
        chunk = recv_or_never(mic) => PumpInput::Mic(chunk),
        chunk = recv_or_never(system_audio) => PumpInput::SystemAudio(chunk),
        frame = video.recv() => PumpInput::Video(frame),
    }
}

async fn recv_or_never<T>(rx: &mut Option<Receiver<T>>) -> Option<T> {
    match rx.as_mut() {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Sound missing from one input, read from the timestamps of what arrived, so
/// it counts what was lost before the loop as well. Pauses are already cut
/// out of those timestamps. All in samples of the recording's rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundGaps {
    next: Option<i64>,
    pub lost: i64,
    pub longest: i64,
    /// Where the first gap starts.
    pub first_at: Option<i64>,
}

impl SoundGaps {
    /// A step smaller than this is timestamp jitter, not lost sound (100 ms).
    const MIN_GAP: i64 = 4_800;
    /// An input opens a little after the first frame and its last buffers are
    /// still on their way at Stop, so the two ends get a second of slack.
    const EDGE_SLACK: i64 = 48_000;

    pub fn observe(&mut self, pts: i64, samples: usize) {
        let min_gap = match self.next {
            Some(_) => Self::MIN_GAP,
            None => Self::EDGE_SLACK,
        };
        self.count_gap(pts, min_gap);
        let end = pts + samples as i64;
        self.next = Some(self.next.map_or(end, |next| next.max(end)));
    }

    /// The take ended at `end`. An input that stopped before that, or never
    /// sent anything, lost the rest.
    pub fn finish(&mut self, end: i64) {
        self.count_gap(end, Self::EDGE_SLACK);
    }

    fn count_gap(&mut self, until: i64, min_gap: i64) {
        let from = self.next.unwrap_or(0);
        let gap = until - from;
        if gap >= min_gap {
            self.lost += gap;
            self.longest = self.longest.max(gap);
            self.first_at.get_or_insert(from);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use tokio::sync::mpsc::channel;

    const VIDEO_DEPTH: usize = 8;
    const MIC_DEPTH: usize = 512;
    const FRAME: f64 = 1.0 / 30.0;
    const MIC_CHUNK: f64 = 512.0 / 48_000.0;
    const SYSTEM_CHUNK: f64 = 0.02;

    struct Heard {
        mic: SoundGaps,
        system: SoundGaps,
        longest_still_picture: f64,
    }

    /// A minute of recording on a virtual clock, through the real channels,
    /// where encoding one frame takes `encode_ms(t)`.
    fn record(encode_ms: impl Fn(f64) -> f64) -> Heard {
        let (video_tx, mut video_rx) = channel::<f64>(VIDEO_DEPTH);
        let (system_tx, system_rx) = channel::<f64>(SYSTEM_AUDIO_CHANNEL_CAPACITY);
        let (mic_tx, mic_rx) = channel::<f64>(MIC_DEPTH);
        let (mut system_rx, mut mic_rx) = (Some(system_rx), Some(mic_rx));
        let (mut next_video, mut next_system, mut next_mic) = (0.0, 0.0, 0.0);
        let (mut mic, mut system) = (SoundGaps::default(), SoundGaps::default());
        let (mut next_fill, mut last_picture, mut longest_still_picture) = (0.0, 0.0, 0.0_f64);
        let mut now = 0.0;
        let pts = |seconds: f64| (seconds * 48_000.0).round() as i64;
        while now < 60.0 {
            // A full queue drops what arrives, as the capture callbacks do.
            while next_video <= now {
                let _ = video_tx.try_send(next_video);
                next_video += FRAME;
            }
            while next_system <= now {
                let _ = system_tx.try_send(next_system);
                next_system += SYSTEM_CHUNK;
            }
            while next_mic <= now {
                let _ = mic_tx.try_send(next_mic);
                next_mic += MIC_CHUNK;
            }
            let input = next_pump_input(&mut video_rx, &mut system_rx, &mut mic_rx).now_or_never();
            match input {
                None => now = next_video.min(next_system).min(next_mic),
                Some(PumpInput::Mic(chunk)) => {
                    mic.observe(pts(chunk.unwrap()), 512);
                    now += 0.000_2;
                }
                Some(PumpInput::SystemAudio(chunk)) => {
                    system.observe(pts(chunk.unwrap()), 960);
                    now += 0.000_1;
                }
                Some(PumpInput::Video(frame)) => {
                    let at = frame.unwrap();
                    let mut encodes = 1.0;
                    if fills_frame_gap(video_rx.len()) {
                        encodes += ((at - next_fill) / FRAME).round().max(0.0);
                    }
                    next_fill = at + FRAME;
                    longest_still_picture = longest_still_picture.max(at - last_picture);
                    last_picture = at;
                    now += encodes * encode_ms(now) / 1000.0;
                }
            }
        }
        Heard {
            mic,
            system,
            longest_still_picture,
        }
    }

    // The Dec 10 take: with equal turns, 40 ms a frame silenced the microphone.
    #[test]
    fn slow_encoding_never_costs_sound() {
        for slow_ms in [34.0, 40.0, 60.0, 100.0, 300.0] {
            let heard = record(|t| {
                if (15.0..45.0).contains(&t) {
                    slow_ms
                } else {
                    5.0
                }
            });
            assert_eq!(heard.mic.lost, 0, "mic at {slow_ms} ms a frame");
            assert_eq!(
                heard.system.lost, 0,
                "computer sound at {slow_ms} ms a frame"
            );
            assert!(
                heard.longest_still_picture < 0.5,
                "picture held {:.1} s at {slow_ms} ms a frame",
                heard.longest_still_picture
            );
        }
    }

    #[test]
    fn one_long_stall_is_ridden_out() {
        let mut stalled = std::cell::Cell::new(false);
        let heard = record(|t| {
            if t >= 20.0 && !stalled.replace(true) {
                4_000.0
            } else {
                5.0
            }
        });
        assert!(*stalled.get_mut());
        assert_eq!(heard.mic.lost, 0);
        assert_eq!(heard.system.lost, 0);
    }

    #[test]
    fn sound_comes_before_a_waiting_frame() {
        let (video_tx, mut video_rx) = channel::<u8>(4);
        let (system_tx, system_rx) = channel::<u8>(4);
        let (mic_tx, mic_rx) = channel::<u8>(4);
        let (mut system_rx, mut mic_rx) = (Some(system_rx), Some(mic_rx));
        video_tx.try_send(1).unwrap();
        system_tx.try_send(2).unwrap();
        system_tx.try_send(3).unwrap();
        mic_tx.try_send(4).unwrap();
        let mut order = Vec::new();
        for _ in 0..4 {
            let input = next_pump_input(&mut video_rx, &mut system_rx, &mut mic_rx)
                .now_or_never()
                .expect("an input is waiting");
            order.push(match input {
                PumpInput::Mic(v) | PumpInput::SystemAudio(v) | PumpInput::Video(v) => v.unwrap(),
            });
        }
        assert_eq!(order, [4, 2, 3, 1]);
    }

    #[test]
    fn a_missing_input_never_ends_the_loop() {
        let (video_tx, mut video_rx) = channel::<u8>(1);
        let mut none: Option<Receiver<u8>> = None;
        let mut none_mic: Option<Receiver<u8>> = None;
        assert!(next_pump_input(&mut video_rx, &mut none, &mut none_mic)
            .now_or_never()
            .is_none());
        drop(video_tx);
        assert!(matches!(
            next_pump_input(&mut video_rx, &mut none, &mut none_mic).now_or_never(),
            Some(PumpInput::Video(None))
        ));
    }

    #[test]
    fn sound_gaps_count_what_is_missing_and_ignore_jitter() {
        let mut gaps = SoundGaps::default();
        gaps.observe(0, 960);
        gaps.observe(1_000, 960); // 40 samples late: jitter
        assert_eq!(gaps.lost, 0);
        gaps.observe(49_960, 960); // a second missing
        gaps.observe(49_000, 960); // late and overlapping: nothing new missing
        gaps.observe(146_920, 960); // two more
        assert_eq!(gaps.lost, 48_000 + 96_000);
        assert_eq!(gaps.longest, 96_000);
        assert_eq!(gaps.first_at, Some(1_960));
    }

    #[test]
    fn an_input_that_stops_or_never_starts_loses_the_rest() {
        const MINUTE: i64 = 60 * 48_000;
        let mut stopped = SoundGaps::default();
        stopped.observe(0, 480_000);
        stopped.finish(MINUTE);
        assert_eq!(stopped.lost, 50 * 48_000);
        assert_eq!(stopped.longest, stopped.lost);
        assert_eq!(stopped.first_at, Some(480_000));

        let mut never = SoundGaps::default();
        never.finish(MINUTE);
        assert_eq!((never.lost, never.first_at), (MINUTE, Some(0)));

        let mut late = SoundGaps::default();
        late.observe(3 * 48_000, 960);
        assert_eq!((late.lost, late.first_at), (3 * 48_000, Some(0)));

        // The ordinary delay at each end is not lost sound.
        let mut whole = SoundGaps::default();
        whole.observe(9_600, (MINUTE - 24_000) as usize);
        whole.finish(MINUTE);
        assert_eq!((whole.lost, whole.first_at), (0, None));
    }
}
