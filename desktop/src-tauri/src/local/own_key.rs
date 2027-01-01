//! Transcription with a provider and the user's own key (OpenRouter, OpenAI,
//! Groq, Deepgram, AssemblyAI, ElevenLabs, Gemini), for a recording saved on
//! this computer. Chosen in the local edition's settings (`local_edition` in
//! settings.json, keys in `local-keys.json`), which both editions read: Clipy
//! Local offers it next to Apple Speech or the downloaded models, the
//! official app as "Your own key" in Settings, Transcription.
//!
//! When a provider is chosen it replaces the built-in engine for recordings
//! (Apple Speech or a downloaded model on the Mac, Clipy's server or a model
//! on Windows). Dictation keeps its own engine. The audio goes to that
//! provider only: a failure fails the take with Retry and never falls back
//! to another engine or to Clipy. Before any audio is sent, `before_send`
//! records where it is going, so the AREC never understates it.
//!
//! Clipy Local on Windows runs providers through `edition::transcribe`, which
//! predates this module; everything else comes here.
//!
//! The official app also runs Clipy transcription (beta) here: Clipy's hosted
//! service, which transcribes with Deepgram on Clipy's key, reached with the
//! signed-in Clipy token. It is a choice in Settings, Transcription on the
//! Mac, Windows and Linux, and the default on Windows and Linux until the
//! user picks a speech model. Same rules as a provider: the
//! recipient is recorded before any audio leaves, a failure fails the take
//! with Retry, nothing falls back, and Dictate keeps its engine.
//!
//! Recordings follow the cloud, not the choice: in the official
//! app, signed in, every take except a Show take (the talk key's)
//! is transcribed by Clipy, whatever "Transcribe with" says
//! (`chosen_for_take`). "Transcribe with" decides only Dictate and Show.
//! Signed out (a guest) and in Clipy Local, takes follow the choice as
//! before, so audio never leaves without an account.

use std::path::Path;

use clipy_local_edition::disclosure::Recipient;
use clipy_local_edition::settings::{stt_config, transcription_plan, TranscriptionPlan};
use tauri::{AppHandle, Runtime};

use super::settings::{load_keys, load_settings};

/// What the settings ask for.
pub(crate) enum OwnKey {
    /// No provider chosen: the built-in engine transcribes.
    Off,
    /// A provider is chosen but cannot run (no key). The take ends with a gap
    /// that says so, and Retry transcribes again once it is fixed.
    Unusable(String),
    /// Clipy transcription is chosen and nobody is signed in: a gap that
    /// says to sign in, then Retry.
    #[allow(dead_code)]
    SignedOut,
    /// A provider is chosen and has its key.
    Ready {
        config: clipy_local_stt::ProviderConfig,
        recipient: Recipient,
    },
}

/// The provider the settings choose for recordings, if any.
pub(crate) fn chosen<R: Runtime>(app: &AppHandle<R>) -> OwnKey {
    let settings = load_settings(app);
    match transcription_plan(&settings) {
        TranscriptionPlan::Provider { kind, recipient } => {
            let keys = load_keys(app);
            match stt_config(
                kind,
                settings.transcription.model.as_deref(),
                keys.transcription_key(kind),
            ) {
                Ok(config) => OwnKey::Ready { config, recipient },
                Err(message) => OwnKey::Unusable(message),
            }
        }
        _ => clipy_choice(app).unwrap_or(OwnKey::Off),
    }
}

/// What transcribes the take in `dir`: Clipy for any take but a Show take
/// while someone is signed in to the official app, else the choice in
/// Settings (`chosen`). A Show take is marked (`TALK_TAKE`) as it starts. A
/// run that `process` marked as a guest's keeps following the choice, so
/// signing in while a guest take is processing never sends it to Clipy (a
/// Retry decides again).
pub(crate) fn chosen_for_take<R: Runtime>(app: &AppHandle<R>, dir: &Path) -> OwnKey {
    // Set to stay on this computer: no provider either, only the engine here.
    if super::stays_on_device(dir) {
        return OwnKey::Off;
    }
    if !super::is_talk_take(dir) && !made_signed_out(dir) {
        if let Some(clipy) = clipy_for_recordings(app) {
            return clipy;
        }
    }
    match chosen(app) {
        // Signed in since: the take still says nothing of it went to Clipy.
        OwnKey::Ready { recipient, .. } if made_signed_out(dir) && is_clipy(&recipient) => OwnKey::SignedOut,
        choice => choice,
    }
}

fn made_signed_out(_dir: &Path) -> bool {
    false
}

/// Whether a new take goes to Clipy or a provider rather than an engine on
/// this computer: `talk` is true for a Show take. The Mac uses it to skip
/// Apple Speech's live pass.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn take_transcribed_elsewhere<R: Runtime>(app: &AppHandle<R>, talk: bool) -> bool {
    (!talk && clipy_for_recordings(app).is_some()) || provider_chosen(app)
}

/// Clipy for a recording, whatever "Transcribe with" says: the official app
/// with someone signed in. `None` signed out and in Clipy Local.

fn clipy_for_recordings<R: Runtime>(_app: &AppHandle<R>) -> Option<OwnKey> {
    None
}

/// Whether a provider, or Clipy transcription, is chosen for recordings
/// (usable or not). Cheap: settings reads. The Mac uses it to skip Apple
/// Speech.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn provider_chosen<R: Runtime>(app: &AppHandle<R>) -> bool {
    matches!(
        transcription_plan(&load_settings(app)),
        TranscriptionPlan::Provider { .. }
    ) || clipy_chosen(app)
}

/// `config` with `words` for Clipy transcription to listen for (Deepgram
/// keyterms). Other providers are returned as they are.
pub(crate) fn with_keyterms(
    config: clipy_local_stt::ProviderConfig,
    words: Vec<String>,
) -> clipy_local_stt::ProviderConfig {
    match config {
        clipy_local_stt::ProviderConfig::Clipy { token, base_url, .. } => {
            clipy_local_stt::ProviderConfig::Clipy {
                token,
                base_url,
                keyterms: words,
                ogg: None,
            }
        }
        other => other,
    }
}

/// `config` with `pcm` compressed for Clipy, an eighth of the upload: ten
/// minutes are 2.4 MB instead of 19. As it was for other providers, and when
/// this FFmpeg has no Opus encoder.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn with_compressed_audio(config: &clipy_local_stt::ProviderConfig, pcm: &[f32]) -> clipy_local_stt::ProviderConfig {
    let mut config = config.clone();
    if let clipy_local_stt::ProviderConfig::Clipy { ogg, .. } = &mut config {
        let samples: Vec<i16> = pcm.iter().map(|x| (x.clamp(-1.0, 1.0) * 32_767.0).round() as i16).collect();
        match crate::ogg_opus::encode_recording(&samples) {
            Ok(file) => *ogg = Some(std::sync::Arc::new(file)),
            Err(error) => tracing::warn!("cloud transcription audio not compressed: {error:#}"),
        }
    }
    config
}

/// The recipient name of Clipy transcription.
const CLIPY: &str = "Clipy";

/// Whether `recipient` is Clipy transcription rather than a provider with
/// the user's key.
pub(crate) fn is_clipy(recipient: &Recipient) -> bool {
    recipient.name == CLIPY
}

/// Clipy transcription for recordings: chosen in Settings, or the default
/// while signed in (`settings::clipy_transcription_on`).

fn clipy_chosen<R: Runtime>(_app: &AppHandle<R>) -> bool {
    false
}

/// Clipy transcription with the signed-in token, or `SignedOut`.

fn clipy_choice<R: Runtime>(_app: &AppHandle<R>) -> Option<OwnKey> {
    None
}

/// Clipy at the host of its API base, e.g. `https://clipy.online` gives
/// `clipy.online`.
#[allow(dead_code)]
fn clipy_recipient(base_url: &str) -> Recipient {
    let host = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = if host.is_empty() {
        "clipy.online"
    } else {
        host
    };
    Recipient {
        name: CLIPY.into(),
        host: host.into(),
    }
}

/// The AREC's sentence on where a take's audio was sent for transcription.
#[allow(dead_code)]
pub(crate) fn sent_statement(recipient: &Recipient) -> String {
    if is_clipy(recipient) {
        format!(
            "The audio was sent to Clipy ({}), which transcribed it with Deepgram.",
            recipient.host
        )
    } else {
        format!(
            "The audio was sent to {} ({}) with your own key for transcription.",
            recipient.name, recipient.host
        )
    }
}

/// What the recorder calls `recipient`.
pub(crate) fn service(recipient: &Recipient) -> &str {
    if is_clipy(recipient) {
        super::CLIPY_CLOUD
    } else {
        &recipient.name
    }
}

pub(crate) fn transcriber(recipient: &Recipient) -> super::Transcriber {
    super::Transcriber::cloud(service(recipient))
}

/// The status line while a take waits for its provider.
pub(crate) fn waiting_message(recipient: &Recipient) -> String {
    if is_clipy(recipient) {
        return "Waiting for the recording to finish, then transcribing through Clipy".into();
    }
    format!(
        "Waiting for the recording to finish, then transcribing with {} using your key",
        recipient.name
    )
}

/// The status line while the audio is with its provider.
fn sending_message(recipient: &Recipient) -> String {
    if is_clipy(recipient) {
        return "Transcribing through Clipy".into();
    }
    format!(
        "Transcribing with {} ({}) using your key",
        recipient.name, recipient.host
    )
}

/// A piece of a recording that Clipy has not answered by now is not going to
/// be quick the next time either.
const PIECE_SLOW: std::time::Duration = std::time::Duration::from_secs(30);

/// Clipy's upload limit is 100 MB, about 54 minutes of the WAV sent. Longer
/// takes are sent in pieces (`clipy_pieces`).
const CLIPY_MAX_MS: u64 = 50 * 60 * 1000;

/// How much of a longer take each Clipy request carries: under the limit, so
/// the quiet moment a piece is cut at always fits.
const CLIPY_PIECE_MS: u64 = 45 * 60 * 1000;

/// The gap for a take Clipy transcription was chosen for while signed out.
const SIGNED_OUT_GAP: &str = "0 ms: Sign in to Clipy to use Clipy transcription. No transcript was made; the recorded audio is unchanged. Sign in, then Retry.";

/// Wait for the seal, then transcribe `video` with the chosen provider.
/// `before_send` runs once, before any audio leaves, and must record the
/// recipient; if it fails nothing is sent.
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[allow(clippy::too_many_arguments)]
/// How long a recording waits before asking Clipy cloud again after a
/// transient failure: three more tries over about 20 s.
const CLIPY_RETRY_WAITS: [std::time::Duration; 3] = [
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(5),
    std::time::Duration::from_secs(15),
];

pub(crate) fn transcribe<R: Runtime>(
    app: &AppHandle<R>,
    dir: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
    video: &std::path::Path,
    transcript: &mut super::Transcript,
    transcript_path: &std::path::Path,
    choice: OwnKey,
    before_send: impl FnOnce(&Recipient) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use anyhow::bail;
    use clipy_local_edition::transcript as gaps;
    use clipy_local_stt::{CancelToken, SttError};

    use super::{media, take_ahead, transcribing, write_json, Transcriber, DEVICE};

    let cancelled = || format!("Local processing cancelled. Saved files remain on this {DEVICE}.");
    // The whole take is sent, so this waits for the seal.
    while !dir.join("metadata.json").exists() {
        if cancel.load(Ordering::SeqCst) {
            bail!(cancelled());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    // The capture is over and the person is waiting for the words: without
    // this the audio is decoded at background priority, which took seconds on
    // a busy Mac.
    super::native(serde_json::json!({"op": "foreground"}))?;
    let duration_ms = std::fs::read(dir.join("metadata.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|metadata| metadata["duration_ms"].as_u64())
        .unwrap_or(0);
    // A retry after a finished transcript keeps it, unless it ended on a
    // setting the user has had the chance to fix.
    if duration_ms > 0
        && transcript.through_ms >= duration_ms
        && !gaps::needs_retry(&transcript.gaps)
    {
        return Ok(());
    }
    // Pieces are not resumable: start over.
    *transcript = super::Transcript::default();
    let finish = |transcript: &mut super::Transcript, gap: &str, through_ms: u64| {
        transcript.gaps.push(gap.to_string());
        transcript.through_ms = through_ms;
        write_json(transcript_path, transcript)
    };
    let (config, recipient) = match choice {
        OwnKey::Off => bail!("No transcription provider is chosen."),
        OwnKey::Unusable(message) => {
            return finish(transcript, &gaps::missing_key_gap(&message), duration_ms);
        }
        OwnKey::SignedOut => return finish(transcript, SIGNED_OUT_GAP, duration_ms),
        OwnKey::Ready { config, recipient } => (config, recipient),
    };
    // Clipy transcription listens for the saved dictionary words only. Names
    // read from the screen stay on this computer, as that setting promises.
    let config = with_keyterms(config, crate::transcription_dictionary::saved_prompt_words());

    let started = std::time::Instant::now();
    let by = transcriber(&recipient);
    // What was transcribed while the take recorded: usually all of it, and
    // then the file is not even read.
    transcribing(app, dir, Some(&by), &sending_message(&recipient))?;
    let rate = media::AUDIO_SAMPLE_RATE;
    let heard = if is_clipy(&recipient) { take_ahead::finish(dir, cancel) } else { Vec::new() };
    // The last piece used up its time without an answer: what is missing is
    // asked for once, not three times more.
    let slow = started.elapsed() > PIECE_SLOW;
    let heard_until = heard.last().map_or(0, |piece| piece.range.end);
    let mut length = (duration_ms * u64::from(rate) / 1000) as usize;
    let mut left = take_ahead::missing(&heard, length);
    let mut pcm = Vec::new();
    if heard.is_empty() || length == 0 || !left.is_empty() {
        transcribing(app, dir, Some(&by), "Preparing audio for transcription")?;
        match media::extract_pcm(video, &dir.join("cancelled"))? {
            Some(samples) => pcm = samples,
            None if heard.is_empty() => return finish(transcript, gaps::NO_AUDIO_GAP, duration_ms),
            None => {}
        }
        length = pcm.len();
        left = take_ahead::missing(&heard, length);
        left.retain_mut(|range| {
            range.end = range.end.min(length);
            range.start < range.end
        });
    }
    if cancel.load(Ordering::SeqCst) {
        bail!(cancelled());
    }
    let sound_ms = samples_ms(length.max(heard_until), rate);
    let through_ms = if duration_ms > 0 { duration_ms } else { sound_ms };
    // Clipy takes at most `CLIPY_MAX_MS` a request, so a longer take goes in
    // pieces, cut at a quiet moment, and the transcripts are joined. Other
    // providers take the whole take (they split it themselves where needed).
    let pieces: Vec<(usize, usize)> = if is_clipy(&recipient) {
        left.into_iter()
            .flat_map(|range| {
                let from = range.start;
                clipy_pieces(&pcm[range], rate as usize).into_iter().map(move |(start, end)| (from + start, from + end))
            })
            .collect()
    } else {
        vec![(0, pcm.len())]
    };
    let ahead_ms = samples_ms(heard.iter().map(|piece| piece.range.len()).sum(), rate);

    if !pieces.is_empty() {
        // Recorded before any audio leaves the computer.
        before_send(&recipient)?;
        transcribing(app, dir, Some(&by), &sending_message(&recipient))?;
    }

    let prepared = started.elapsed();
    // The providers poll a CancelToken; the job is cancelled through an
    // AtomicBool. A watcher on a scoped thread joins the two.
    let token = CancelToken::new();
    let finished = AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !finished.load(Ordering::SeqCst) {
                if cancel.load(Ordering::SeqCst) {
                    token.cancel();
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        // Clipy cloud is asked again after a dropped connection, a timeout
        // or a server error, before the take fails with Retry.
        let waits: &[Duration] = if is_clipy(&recipient) && !slow { &CLIPY_RETRY_WAITS } else { &[] };
        let mut done: Vec<_> =
            heard.into_iter().map(|piece| (samples_ms(piece.range.start, rate), piece.words)).collect();
        let mut failed = None;
        for (index, &(start, end)) in pieces.iter().enumerate() {
            if pieces.len() > 1 {
                let _ = transcribing(
                    app,
                    dir,
                    Some(&by),
                    &format!("{} (part {} of {})", sending_message(&recipient), index + 1, pieces.len()),
                );
            }
            let config = with_compressed_audio(&config, &pcm[start..end]);
            let piece = clipy_local_stt::transcribe_with_provider_retrying(
                &pcm[start..end],
                &config,
                &token,
                waits,
                |attempt, error| {
                    tracing::warn!(attempt, "cloud transcription failed, trying again: {error}");
                    let again = Transcriber::Cloud { service: service(&recipient).into(), retrying: true };
                    let _ = transcribing(
                        app,
                        dir,
                        Some(&again),
                        &format!("Clipy did not answer, trying again ({attempt} of {})", waits.len() + 1),
                    );
                },
            );
            match piece {
                Ok(piece) => done.push((samples_ms(start, rate), piece)),
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
        }
        finished.store(true, Ordering::SeqCst);
        match failed {
            Some(error) => Err(error),
            None => {
                done.sort_by_key(|(at, _)| *at);
                Ok(join_pieces(done))
            }
        }
    });
    drop(pcm);
    // How long each part took, for "why was this one slow".
    tracing::info!(
        audio_seconds = sound_ms / 1000,
        ahead_seconds = ahead_ms / 1000,
        audio_ms = prepared.as_millis() as u64,
        cloud_ms = (started.elapsed() - prepared).as_millis() as u64,
        ok = result.is_ok(),
        "cloud transcription finished"
    );

    match result {
        Ok(result) => {
            transcript.segments = gaps::segment_values(
                result
                    .segments
                    .into_iter()
                    .map(|s| (s.start_ms, s.end_ms, s.text)),
                through_ms,
            );
            transcript.gaps.extend(
                result
                    .gaps
                    .iter()
                    .map(|g| gaps::gap_line(g.start_ms, g.end_ms, &g.reason)),
            );
            if transcript.segments.is_empty() && transcript.gaps.is_empty() {
                transcript.gaps.push(gaps::NO_SPEECH_GAP.to_string());
            }
            transcript.language = result.language;
            transcript.through_ms = through_ms;
            write_json(transcript_path, transcript)
        }
        Err(SttError::Cancelled) => bail!(cancelled()),
        // Provider errors name the provider and the HTTP status only, never
        // the key or a response body.
        Err(error) => bail!(
            "{}. Your recording remains on this {DEVICE}; Retry to transcribe again.",
            error.to_string().trim_end_matches('.')
        ),
    }
}

/// Where a take is cut for Clipy: pieces of at most `CLIPY_PIECE_MS`, each
/// ending at the quietest tenth of a second in the 30 s before its limit, so
/// a cut rarely splits a word. A take within `CLIPY_MAX_MS` is one piece.
fn clipy_pieces(pcm: &[f32], rate: usize) -> Vec<(usize, usize)> {
    let max = (CLIPY_MAX_MS as usize / 1000) * rate;
    if pcm.len() <= max {
        return vec![(0, pcm.len())];
    }
    let piece = (CLIPY_PIECE_MS as usize / 1000) * rate;
    let search = 30 * rate;
    let window = (rate / 10).max(1);
    let mut pieces = Vec::new();
    let mut start = 0;
    while pcm.len() - start > piece {
        let limit = start + piece;
        let cut = super::take_ahead::quietest(pcm, limit - search..limit, window);
        pieces.push((start, cut));
        start = cut;
    }
    pieces.push((start, pcm.len()));
    pieces
}

fn samples_ms(samples: usize, rate: u32) -> u64 {
    samples as u64 * 1000 / u64::from(rate)
}

/// Joins the pieces' transcripts on the take's clock. The language is the
/// one of the piece with the most words.
fn join_pieces(pieces: Vec<(u64, clipy_local_stt::Transcript)>) -> clipy_local_stt::Transcript {
    let mut joined = clipy_local_stt::Transcript {
        segments: Vec::new(),
        engine: String::new(),
        language: None,
        gaps: Vec::new(),
    };
    let mut most_words = 0;
    for (offset, piece) in pieces {
        let words: usize = piece.segments.iter().map(|s| s.text.split_whitespace().count()).sum();
        if joined.engine.is_empty() {
            joined.engine = piece.engine;
        }
        if piece.language.is_some() && (joined.language.is_none() || words > most_words) {
            joined.language = piece.language;
            most_words = words;
        }
        joined.segments.extend(piece.segments.into_iter().map(|mut s| {
            s.start_ms += offset;
            s.end_ms += offset;
            s
        }));
        joined.gaps.extend(piece.gaps.into_iter().map(|mut g| {
            g.start_ms += offset;
            g.end_ms += offset;
            g
        }));
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_takes_go_to_clipy_in_pieces_cut_at_a_quiet_moment() {
        let rate = 100; // samples a second, so the test stays small
        let ms = |samples: usize| samples as u64 * 1000 / rate as u64;
        // Within the limit: one piece.
        let short = vec![0.5f32; (CLIPY_MAX_MS as usize / 1000) * rate];
        assert_eq!(clipy_pieces(&short, rate), vec![(0, short.len())]);
        // Two hours of sound with one quiet moment 10 s before each limit.
        let mut long = vec![0.5f32; 2 * 3600 * rate];
        let piece = (CLIPY_PIECE_MS as usize / 1000) * rate;
        for limit in [piece, 2 * piece] {
            for x in &mut long[limit - 10 * rate..limit - 10 * rate + rate / 10] {
                *x = 0.0;
            }
        }
        let pieces = clipy_pieces(&long, rate);
        assert_eq!(pieces.len(), 3);
        assert_eq!(pieces[0].0, 0);
        assert_eq!(pieces.last().unwrap().1, long.len());
        for pair in pieces.windows(2) {
            assert_eq!(pair[0].1, pair[1].0, "pieces meet");
        }
        for &(start, end) in &pieces {
            assert!(ms(end - start) <= CLIPY_MAX_MS);
        }
        // The first cut is in the quiet tenth of a second.
        let quiet = piece - 10 * rate;
        assert!(pieces[0].1 >= quiet && pieces[0].1 <= quiet + rate / 10, "{pieces:?}");
    }

    #[test]
    fn joined_pieces_keep_the_take_clock_and_the_main_language() {
        let segment = |start_ms, text: &str| clipy_local_stt::Segment {
            start_ms,
            end_ms: start_ms + 1000,
            text: text.into(),
        };
        let first = clipy_local_stt::Transcript {
            segments: vec![segment(0, "namaste")],
            engine: "clipy".into(),
            language: Some("hi".into()),
            gaps: vec![],
        };
        let second = clipy_local_stt::Transcript {
            segments: vec![segment(500, "this part is mostly in English")],
            engine: "clipy".into(),
            language: Some("en".into()),
            gaps: vec![clipy_local_stt::Gap { start_ms: 2000, end_ms: 3000, reason: "noise".into() }],
        };
        let joined = join_pieces(vec![(0, first), (60_000, second)]);
        assert_eq!(joined.segments[1].start_ms, 60_500);
        assert_eq!(joined.gaps[0].start_ms, 62_000);
        assert_eq!(joined.language.as_deref(), Some("en"));
        assert_eq!(joined.engine, "clipy");
    }

    #[test]
    fn the_recorder_is_told_who_transcribes() {
        let by = |name: &str| {
            let recipient = Recipient { name: name.into(), host: "x".into() };
            serde_json::to_value(transcriber(&recipient)).unwrap()
        };
        // The shape `desktop/src/lib/localStage.ts` reads.
        assert_eq!(by(CLIPY), serde_json::json!({"by": "cloud", "service": "Clipy cloud", "retrying": false}));
        assert_eq!(by("Groq")["service"], "Groq");
        let here = |instead_of: Option<&str>| {
            serde_json::to_value(super::super::Transcriber::Device { instead_of: instead_of.map(Into::into) }).unwrap()
        };
        assert_eq!(here(None), serde_json::json!({"by": "device"}));
        assert_eq!(here(Some("Clipy cloud")), serde_json::json!({"by": "device", "instead_of": "Clipy cloud"}));
    }

    #[test]
    fn clipy_is_named_at_its_api_host() {
        let clipy = clipy_recipient("https://clipy.online");
        assert!(is_clipy(&clipy));
        assert_eq!(clipy.host, "clipy.online");
        let local = clipy_recipient("http://localhost:3000/");
        assert_eq!(local.host, "localhost:3000");
        assert_eq!(
            sent_statement(&clipy),
            "The audio was sent to Clipy (clipy.online), which transcribed it with Deepgram."
        );
        assert_eq!(
            waiting_message(&clipy),
            "Waiting for the recording to finish, then transcribing through Clipy"
        );
        let provider = Recipient {
            name: "OpenRouter".into(),
            host: "openrouter.ai".into(),
        };
        assert!(!is_clipy(&provider));
        assert_eq!(
            sent_statement(&provider),
            "The audio was sent to OpenRouter (openrouter.ai) with your own key for transcription."
        );
        assert!(SIGNED_OUT_GAP.ends_with(clipy_local_edition::transcript::RETRY_HINT));
        for line in [SIGNED_OUT_GAP, &sent_statement(&clipy)] {
            assert!(!line.contains('\u{2014}'), "{line}");
        }
    }
}
