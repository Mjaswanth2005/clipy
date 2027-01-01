//! A recording's words, made while it records.
//!
//! An ordinary recording used to send its sound to Clipy cloud only after
//! Stop: seal the MP4, decode all of it, upload it, wait for the transcript
//! of the whole take. Now the recording's mixed audio (exactly what the MP4
//! gets) is copied at 16 kHz while the take runs and cut at the speaker's
//! pauses into pieces of half a minute or so. Each piece is transcribed right
//! away, by the same request a whole take is sent with, so the engine, the
//! words it listens for and the allowance are the same. At Stop only the
//! words after the last pause are left, and they are asked for before the
//! video is saved.
//!
//! Only a shortcut: whatever is missing at the end (a piece that failed, the
//! rest after a jump in the audio clock) is read from the finished file and
//! sent as before (`own_key::transcribe`), and only that part of it. A piece
//! still on its way at Stop is waited for, never sent again beside it.
//!
//! Pieces rather than a live stream (`cloud_stream`): a stream would have to
//! stay open through an hour of pauses and dropped connections, holds one of
//! the few live places dictation needs, and its words have no times of their
//! own, which the AREC and its key moments need.
//!
//! The capture pump only calls `push`, which never blocks. The Show take has
//! its own two paths, for its paste: `model_ahead` and `show_stream`.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clipy_local_stt::audio::{detect_silences, SILENCE_NOISE_DB};
use clipy_local_stt::{CancelToken, SttError, Transcript};
use parking_lot::{Condvar, Mutex};

use super::model_ahead::{AudioClock, Place};
use crate::dictation::{Pcm16k, PCM_RATE};

const RATE: usize = PCM_RATE as usize;
/// About 10 s of the mixer's chunks, as in `model_ahead`.
const QUEUE_DEPTH: usize = 512;
/// The least audio in a piece. Shorter ones would be heard with less of what
/// was said around them, longer ones leave more to do at Stop.
const MIN_PIECE: usize = RATE * 30;
/// A piece is cut inside a pause at least this long, usually between two
/// sentences, at most `CUT_INTO_PAUSE_SEC` past its start.
const CUT_PAUSE_SEC: f64 = 0.8;
const CUT_INTO_PAUSE_SEC: f64 = 0.2;
/// With no such pause (music, a loud room, someone in a hurry) a piece is cut
/// here, at the quietest tenth of a second of its last `SEARCH`.
const MAX_PIECE: usize = RATE * 75;
const SEARCH: usize = RATE * 15;
/// How much new audio between looks for a pause.
const LOOK_EVERY: usize = RATE / 2;
/// Less than this holds no word.
const NOTHING: usize = RATE * 3 / 10;
/// Audio that never gets louder than this (-60 dB) is not sent.
const SILENT: f32 = 0.001;
/// One for the piece on its way, one for the last piece at Stop. Clipy takes
/// two requests at once from an account.
const WORKERS: usize = 2;
/// Pieces waiting, at most. More pile up only when the service is slower than
/// the speaker; those are read from the file instead, so memory stays small.
const MAX_WAITING: usize = 6;
/// How long after Stop the last pieces may take. Longer than a request may
/// (150 s and its upload), so this never leaves one that would still answer:
/// it cannot be called back, and the same sound sent again would count twice.
const LAST_WAIT: Duration = Duration::from_secs(200);

/// Transcribes one piece. Runs on a background thread and gives up when the
/// token is cancelled.
pub(crate) type Engine = dyn Fn(&[f32], &CancelToken) -> Result<Transcript, SttError> + Send + Sync;

/// True while a take's audio is copied, so the mixer skips the mono mix for
/// every other recording.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The take being recorded.
static RECORDING: Mutex<Option<Running>> = Mutex::new(None);
/// Takes whose last words are still on their way.
static ENDED: Mutex<Vec<(PathBuf, Arc<Work>)>> = Mutex::new(Vec::new());

struct Chunk {
    samples: Vec<f32>,
    rate: u32,
    pts: u64,
}

struct Running {
    dir: PathBuf,
    tx: SyncSender<Chunk>,
    work: Arc<Work>,
}

/// One take's pieces.
#[derive(Default)]
struct Work {
    state: Mutex<State>,
    changed: Condvar,
    cancel: CancelToken,
    /// The pump could not hand a chunk over: the copy ends there.
    dropped: AtomicBool,
}

#[derive(Default)]
struct State {
    waiting: std::collections::VecDeque<(usize, Vec<f32>)>,
    /// Pieces being transcribed now.
    working: usize,
    /// Nothing more is added.
    complete: bool,
    /// The service refused in a way that will not change (sign-in, minutes).
    refused: bool,
    done: Vec<Piece>,
}

/// A transcribed part of a take, in 16 kHz samples from its start.
pub(crate) struct Piece {
    pub(crate) range: Range<usize>,
    /// On the piece's own clock.
    pub(crate) words: Transcript,
}

/// Whether the mixer should hand its audio to `push`.
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Starts copying the audio of the take in `dir`, which `engine` transcribes
/// piece by piece. Any failure leaves nothing running, and the take is
/// transcribed from its file.
pub(crate) fn begin(dir: &Path, engine: Arc<Engine>) {
    // A take that never ended (a capture that failed to start).
    if let Some(old) = RECORDING.lock().take() {
        old.work.stop();
    }
    match start(dir, engine) {
        Ok(running) => {
            *RECORDING.lock() = Some(running);
            ACTIVE.store(true, Ordering::Relaxed);
        }
        Err(error) => {
            ACTIVE.store(false, Ordering::Relaxed);
            tracing::warn!("recording not transcribed while it runs: {error}");
        }
    }
}

fn start(dir: &Path, engine: Arc<Engine>) -> std::io::Result<Running> {
    let work = Arc::new(Work::default());
    let (tx, rx) = sync_channel(QUEUE_DEPTH);
    let spawned = (|| {
        for _ in 0..WORKERS {
            let (work, engine) = (work.clone(), engine.clone());
            std::thread::Builder::new()
                .name("clipy-take-words".into())
                .spawn(move || work.transcribe(&*engine))?;
        }
        let work = work.clone();
        std::thread::Builder::new()
            .name("clipy-take-copy".into())
            .spawn(move || feed(rx, &work))
    })();
    if let Err(error) = spawned {
        work.stop();
        return Err(error);
    }
    Ok(Running { dir: dir.to_path_buf(), tx, work })
}

/// One chunk of the recording's mixed mono audio, which starts at sample
/// `pts` of the recording's audio clock. Called from the capture pump: what
/// cannot be handed over at once ends the copy.
pub(crate) fn push(samples: &[f32], rate: u32, pts: u64) {
    if !is_active() || samples.is_empty() || rate == 0 {
        return;
    }
    // Held only while a take begins or ends.
    let Some(guard) = RECORDING.try_lock() else { return };
    let Some(running) = guard.as_ref() else { return };
    if running.work.dropped.load(Ordering::Relaxed) {
        return;
    }
    let chunk = Chunk { samples: samples.to_vec(), rate, pts };
    if let Err(TrySendError::Full(_)) = running.tx.try_send(chunk) {
        running.work.dropped.store(true, Ordering::Relaxed);
    }
}

/// The capture has handed over its last audio: the last words are asked for
/// now, while the recorder still saves the file.
pub(crate) fn end_audio() {
    ACTIVE.store(false, Ordering::Relaxed);
    // Dropping `tx` ends the copy, which hands the rest over.
    if let Some(Running { dir, work, .. }) = RECORDING.lock().take() {
        ENDED.lock().push((dir, work));
    }
}

/// The parts of the finished take in `dir` that were transcribed while it
/// recorded, in order. Blocking: waits for the last ones. Empty when nothing
/// was.
pub(crate) fn finish(dir: &Path, cancel: &AtomicBool) -> Vec<Piece> {
    let work = {
        let mut ended = ENDED.lock();
        let Some(at) = ended.iter().position(|(of, _)| of == dir) else { return Vec::new() };
        ended.swap_remove(at).1
    };
    work.finish(LAST_WAIT, cancel)
}

/// Drops what is left of the take in `dir` (a discarded take, the end of its
/// processing): nothing more of it is sent, and nobody waits for a request on
/// its way. A no-op for any other take.
pub(crate) fn end(dir: &Path) {
    let mut recording = RECORDING.lock();
    if recording.as_ref().is_some_and(|running| running.dir == dir) {
        ACTIVE.store(false, Ordering::Relaxed);
        if let Some(running) = recording.take() {
            running.work.stop();
        }
    }
    drop(recording);
    ENDED.lock().retain(|(of, work)| {
        if of == dir {
            work.stop();
        }
        of != dir
    });
}

impl Work {
    /// Hands over the piece that starts at sample `at`.
    fn add(&self, at: usize, pcm: Vec<f32>) {
        if pcm.len() < NOTHING || pcm.iter().all(|x| x.abs() < SILENT) {
            // Nothing to hear is a transcript too: it is not read again.
            let words = Transcript { segments: vec![], engine: String::new(), language: None, gaps: vec![] };
            self.state.lock().done.push(Piece { range: at..at + pcm.len(), words });
            return;
        }
        let mut state = self.state.lock();
        if state.refused || state.waiting.len() >= MAX_WAITING {
            return;
        }
        state.waiting.push_back((at, pcm));
        self.changed.notify_all();
    }

    fn complete(&self) {
        self.state.lock().complete = true;
        self.changed.notify_all();
    }

    fn stop(&self) {
        self.cancel.cancel();
        let mut state = self.state.lock();
        state.waiting.clear();
        state.complete = true;
        self.changed.notify_all();
    }

    /// A worker thread.
    fn transcribe(&self, engine: &Engine) {
        loop {
            let (at, pcm) = {
                let mut state = self.state.lock();
                loop {
                    if let Some(piece) = state.waiting.pop_front() {
                        state.working += 1;
                        break piece;
                    }
                    if state.complete {
                        return;
                    }
                    self.changed.wait(&mut state);
                }
            };
            // The count must come down whatever the engine does.
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine(&pcm, &self.cancel)));
            let mut state = self.state.lock();
            state.working -= 1;
            match answer {
                Ok(Ok(words)) if !self.cancel.is_cancelled() => {
                    state.done.push(Piece { range: at..at + pcm.len(), words });
                }
                Ok(Err(error)) if !self.cancel.is_cancelled() => {
                    tracing::warn!("a piece of a recording was not transcribed while it ran: {error}");
                    if !error.is_transient() {
                        state.refused = true;
                        state.waiting.clear();
                    }
                }
                _ => {}
            }
            self.changed.notify_all();
        }
    }

    fn finish(&self, wait: Duration, cancel: &AtomicBool) -> Vec<Piece> {
        let deadline = Instant::now() + wait;
        let mut state = self.state.lock();
        while !(state.complete && state.waiting.is_empty() && state.working == 0) {
            if cancel.load(Ordering::SeqCst) || Instant::now() >= deadline {
                break;
            }
            self.changed.wait_for(&mut state, Duration::from_millis(100));
        }
        let mut done = std::mem::take(&mut state.done);
        drop(state);
        self.stop();
        done.sort_by_key(|piece| piece.range.start);
        done
    }
}

/// The copy thread: downsamples each chunk, in order, and hands a piece over
/// at each pause.
fn feed(rx: Receiver<Chunk>, work: &Work) {
    let mut fresh = Pcm16k::new((MAX_PIECE / RATE) as u64 + 30);
    // Where `fresh` starts in the take.
    let mut from = 0;
    let mut looked = 0;
    let mut clock = AudioClock::default();
    let mut broken = false;
    for chunk in rx {
        if broken || work.cancel.is_cancelled() {
            // Keep taking chunks so the pump never fills the queue.
            continue;
        }
        match clock.place(chunk.pts, chunk.samples.len() as u64, chunk.rate) {
            Place::Next => {}
            Place::Pad(silence) => fresh.push(&vec![0.0; silence as usize], chunk.rate),
            Place::Broken => {
                // What was copied so far is right; the rest is in the file.
                broken = true;
                continue;
            }
        }
        fresh.push(&chunk.samples, chunk.rate);
        if fresh.samples().len() < looked + LOOK_EVERY {
            continue;
        }
        looked = fresh.samples().len();
        if let Some(cut) = next_cut(fresh.samples()) {
            work.add(from, fresh.take(cut));
            from += cut;
            looked = 0;
        }
    }
    if !work.cancel.is_cancelled() {
        work.add(from, fresh.finish().0);
    }
    work.complete();
}

/// Where to cut `fresh` (audio not yet handed over): inside its latest pause,
/// or at a quiet moment once it is `MAX_PIECE` long.
fn next_cut(fresh: &[f32]) -> Option<usize> {
    if fresh.len() < MIN_PIECE {
        return None;
    }
    // From a little before the first place a piece may end, so a pause that
    // began there is found whole.
    let first = MIN_PIECE - RATE;
    let pause = detect_silences(&fresh[first..], SILENCE_NOISE_DB, CUT_PAUSE_SEC)
        .iter()
        .rev()
        .map(|pause| {
            let into = CUT_INTO_PAUSE_SEC.min((pause.end_sec - pause.start_sec) / 2.0);
            first + ((pause.start_sec + into) * RATE as f64) as usize
        })
        .find(|&cut| cut >= first && cut <= fresh.len());
    pause.or_else(|| {
        (fresh.len() >= MAX_PIECE).then(|| quietest(fresh, MAX_PIECE - SEARCH..MAX_PIECE, RATE / 10))
    })
}

/// The middle of the quietest `window` samples of `pcm` within `range`.
pub(crate) fn quietest(pcm: &[f32], range: std::ops::Range<usize>, window: usize) -> usize {
    let mut cut = range.end;
    let mut quietest = f32::INFINITY;
    let mut at = range.start;
    while at + window <= range.end {
        let energy: f32 = pcm[at..at + window].iter().map(|x| x * x).sum();
        if energy < quietest {
            quietest = energy;
            cut = at + window / 2;
        }
        at += window;
    }
    cut
}

/// The parts of a take of `total` samples that `pieces` (in order) do not
/// cover. Gaps too short for a word are left out.
pub(crate) fn missing(pieces: &[Piece], total: usize) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for piece in pieces {
        if piece.range.start > at + NOTHING {
            out.push(at..piece.range.start);
        }
        at = at.max(piece.range.end);
    }
    // The recorder's length and the copy's differ by up to half a second.
    if total > at + RATE / 2 {
        out.push(at..total);
    }
    out
}

/// Held by a test that records: there is one take being recorded.
#[cfg(test)]
pub(super) static ONE_TAKE: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use clipy_local_stt::Segment;

    /// `seconds` of speech-like noise with a pause of `pause` s at the end.
    fn talk(seconds: f64, pause: f64) -> Vec<f32> {
        let speech = ((seconds - pause) * RATE as f64) as usize;
        let mut out: Vec<f32> = (0..speech).map(|i| if i % 7 < 3 { 0.3 } else { -0.3 }).collect();
        out.resize((seconds * RATE as f64) as usize, 0.0);
        out
    }

    fn words(text: &str) -> Transcript {
        Transcript {
            segments: vec![Segment { start_ms: 0, end_ms: 1000, text: text.into() }],
            engine: "test".into(),
            language: Some("en".into()),
            gaps: vec![],
        }
    }

    fn run(work: &Arc<Work>, engine: Arc<Engine>, sound: &[f32], jump_at: Option<usize>) {
        for _ in 0..WORKERS {
            let (work, engine) = (work.clone(), engine.clone());
            std::thread::spawn(move || work.transcribe(&*engine));
        }
        let (tx, rx) = sync_channel(QUEUE_DEPTH);
        let copy = {
            let work = work.clone();
            std::thread::spawn(move || feed(rx, &work))
        };
        for (i, chunk) in sound.chunks(1024).enumerate() {
            let jump = if jump_at.is_some_and(|at| i * 1024 >= at) { 10 * RATE } else { 0 };
            let pts = (i * 1024 + jump) as u64;
            tx.send(Chunk { samples: chunk.to_vec(), rate: PCM_RATE, pts }).unwrap();
        }
        drop(tx);
        copy.join().unwrap();
    }

    static GO_ON: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_take_is_cut_at_its_pauses_and_nothing_is_left_out() {
        let mut sound = Vec::new();
        for _ in 0..12 {
            sound.extend(talk(11.0, 1.0));
        }
        let sent: Arc<Mutex<Vec<usize>>> = Arc::default();
        let log = sent.clone();
        let work = Arc::new(Work::default());
        let engine: Arc<Engine> = Arc::new(move |pcm, _| {
            log.lock().push(pcm.len());
            Ok(words("hello"))
        });
        run(&work, engine, &sound, None);
        let pieces = work.finish(LAST_WAIT, &GO_ON);
        assert_eq!(pieces[0].range.start, 0);
        for pair in pieces.windows(2) {
            assert_eq!(pair[0].range.end, pair[1].range.start, "pieces meet");
        }
        assert!(pieces.last().unwrap().range.end + 2 >= sound.len());
        assert!(missing(&pieces, sound.len()).is_empty());
        // 32 s, 65 s, 98 s: the third pause of eleven seconds each.
        assert_eq!(pieces.len(), 4);
        for piece in &pieces[..3] {
            let cut = piece.range.end;
            assert!(sound[cut - 100..cut + 100].iter().all(|x| *x == 0.0), "cut in a pause");
            assert!(piece.range.len() >= MIN_PIECE - RATE);
        }
        assert_eq!(sent.lock().iter().sum::<usize>(), pieces.last().unwrap().range.end);
    }

    #[test]
    fn talk_without_a_pause_is_still_cut() {
        assert_eq!(next_cut(&talk(29.0, 0.0)), None);
        assert_eq!(next_cut(&talk(74.0, 0.0)), None);
        let mut sound = talk(76.0, 0.0);
        let quiet = RATE * 70;
        sound[quiet..quiet + RATE / 5].fill(0.01);
        let cut = next_cut(&sound).unwrap();
        assert!((quiet..quiet + RATE / 5).contains(&cut), "{cut}");
    }

    #[test]
    fn a_piece_that_failed_is_missing_and_the_others_stay() {
        let sound = talk(33.0, 1.0).repeat(3);
        let work = Arc::new(Work::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let engine: Arc<Engine> = Arc::new(move |_, _| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("the first piece");
            }
            Ok(words("hello"))
        });
        run(&work, engine, &sound, None);
        let pieces = work.finish(LAST_WAIT, &GO_ON);
        let missing = missing(&pieces, sound.len());
        assert_eq!(missing.len(), 1);
        let covered: usize = pieces.iter().map(|p| p.range.len()).sum();
        assert!(covered + missing[0].len() + 2 >= sound.len());
    }

    #[test]
    fn a_refusal_stops_sending() {
        let sound = talk(33.0, 1.0).repeat(6);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        let work = Arc::new(Work::default());
        let engine: Arc<Engine> = Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Err(SttError::Cancelled)
        });
        run(&work, engine, &sound, None);
        // The silence at the end needs no answer.
        assert!(work.finish(LAST_WAIT, &GO_ON).iter().all(|piece| piece.words.segments.is_empty()));
        assert!(calls.load(Ordering::SeqCst) <= WORKERS);
        assert_eq!(missing(&[], sound.len()), [0..sound.len()]);
    }

    #[test]
    fn after_a_jump_in_the_clock_the_file_has_the_rest() {
        let sound = talk(33.0, 1.0).repeat(3);
        let jump = RATE * 50;
        let work = Arc::new(Work::default());
        run(&work, Arc::new(|_, _| Ok(words("hello"))), &sound, Some(jump));
        let pieces = work.finish(LAST_WAIT, &GO_ON);
        let end = pieces.last().unwrap().range.end;
        assert!(end <= jump + 1024 && end + 1024 >= jump, "{end}");
        assert_eq!(missing(&pieces, sound.len()), [end..sound.len()]);
    }

    #[test]
    fn a_silent_take_is_not_sent() {
        let sound = vec![0.0; RATE * 70];
        let work = Arc::new(Work::default());
        run(&work, Arc::new(|_, _| panic!("nothing to hear")), &sound, None);
        let pieces = work.finish(LAST_WAIT, &GO_ON);
        assert!(missing(&pieces, sound.len()).is_empty());
        assert!(pieces.iter().all(|p| p.words.segments.is_empty()));
    }

    #[test]
    fn a_stuck_piece_does_not_hold_the_take_up() {
        let sound = talk(33.0, 1.0);
        let work = Arc::new(Work::default());
        let engine: Arc<Engine> = Arc::new(|_, cancel| {
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(SttError::Cancelled)
        });
        run(&work, engine, &sound, None);
        let started = Instant::now();
        assert!(work.finish(Duration::from_millis(200), &GO_ON).is_empty());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_take_ends_with_its_own_words_and_a_discarded_one_with_none() {
        let _one = ONE_TAKE.lock();
        let (a, b) = (Path::new("/take/a"), Path::new("/take/b"));
        let sound = talk(5.0, 1.0);
        let feed = |from: usize| {
            for (i, chunk) in sound.chunks(1024).enumerate() {
                push(chunk, PCM_RATE, (from + i * 1024) as u64);
            }
        };
        begin(a, Arc::new(|_, _| Ok(words("first"))));
        feed(0);
        end_audio();
        assert!(!is_active());
        // The next take starts while the first one is still finished.
        begin(b, Arc::new(|_, _| Ok(words("second"))));
        assert!(is_active());
        feed(0);
        let heard = finish(a, &GO_ON);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].words.segments[0].text, "first");
        end(a);
        assert!(is_active(), "the first take's end leaves the next one alone");
        end(b);
        assert!(!is_active());
        end_audio();
        assert!(finish(b, &GO_ON).is_empty());
    }
}
