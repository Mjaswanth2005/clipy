//! Deepgram pre-recorded `/v1/listen`, with utterances for segment boundaries.
//! Also Clipy's hosted transcription, which serves the same `/v1/listen`
//! with the signed-in Clipy token and runs Deepgram on Clipy's key.

use std::time::Duration;

use serde::Deserialize;

use super::http::{
    client, client_connecting_within, request_json_retrying, request_json_retrying_clipy,
    upload_body,
};
use super::{engine_name, AudioInput};
use crate::chunking::{group_words_for_language, to_timeline_within, RelativeSegment, TimedWord};
use crate::error::{ProviderError, Result};
use crate::util::join_url;
use crate::Transcript;

pub const DEEPGRAM_BASE_URL: &str = "https://api.deepgram.com";
pub const DEEPGRAM_DEFAULT_MODEL: &str = "nova-3";
const PROVIDER: &str = "deepgram";

#[derive(Deserialize)]
struct Answer {
    results: Results,
}

#[derive(Deserialize)]
struct Results {
    utterances: Option<Vec<Utterance>>,
    channels: Option<Vec<Channel>>,
}

#[derive(Deserialize)]
struct Utterance {
    start: f64,
    end: f64,
    transcript: String,
}

#[derive(Deserialize)]
struct Channel {
    detected_language: Option<String>,
    alternatives: Option<Vec<Alternative>>,
}

#[derive(Deserialize)]
struct Alternative {
    words: Option<Vec<Word>>,
    /// `language=multi` names no detected language; it lists the languages
    /// it heard, the one with the most words first.
    languages: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Word {
    start: f64,
    end: f64,
    word: String,
    punctuated_word: Option<String>,
}

pub(crate) fn transcribe(
    input: &AudioInput,
    api_key: &str,
    model: Option<&str>,
    base_url: Option<&str>,
) -> Result<Transcript> {
    let model = model
        .filter(|m| !m.is_empty())
        .unwrap_or(DEEPGRAM_DEFAULT_MODEL);
    let url = join_url(base_url.unwrap_or(DEEPGRAM_BASE_URL), "v1/listen");
    let query = [
        ("model", model),
        ("smart_format", "true"),
        ("punctuate", "true"),
        ("utterances", "true"),
        ("detect_language", "true"),
    ];
    let http = client()?;
    let raw = request_json_retrying(PROVIDER, input.cancel, || {
        Ok(http
            .post(&url)
            .query(&query)
            .header("Authorization", format!("Token {api_key}"))
            .header("Content-Type", "audio/wav")
            .body(upload_body(input.wav(), input.cancel)))
    })?;
    parse(raw, input, PROVIDER, engine_name(PROVIDER, Some(model)))
}

/// Clipy's proxy forwards at most 50 keyterms of at most 100 characters
/// (`lib/stt/deepgramProxy.ts`); duplicates and blanks are dropped first.
const CLIPY_MAX_KEYTERMS: usize = 50;
const CLIPY_MAX_KEYTERM_CHARS: usize = 100;

fn clipy_keyterms(words: &[String]) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for word in words {
        let term = word.trim();
        if term.is_empty()
            || term.chars().count() > CLIPY_MAX_KEYTERM_CHARS
            || out.iter().any(|seen| seen.eq_ignore_ascii_case(term))
        {
            continue;
        }
        out.push(term);
        if out.len() == CLIPY_MAX_KEYTERMS {
            break;
        }
    }
    out
}

/// How long one request to Clipy may take: the upload at 64 KB a second, the
/// slowest worth waiting for, and the answer. Cloudflare gives up on an answer
/// after 125 s, so nothing comes later than that. Without its own limit a
/// connection that died (Wi-Fi changed, the lid was closed) held a take for
/// the hour the other providers get.
fn clipy_timeout(upload_bytes: usize) -> Duration {
    Duration::from_secs(150 + upload_bytes as u64 / 64_000)
}

/// Whether the same audio may pass as WAV when Clipy refused it compressed:
/// it could not be read, or it looked longer or larger than allowed (the
/// server guesses the length of compressed audio on the high side).
fn worth_sending_as_wav(status: Option<u16>) -> bool {
    matches!(status, Some(400 | 402 | 413 | 415 | 422))
}

/// Clipy's hosted transcription: `base_url` is Clipy's API base (for
/// example `https://clipy.online`), `token` the signed-in Clipy token. Clipy
/// picks the model; its error messages are shown as they are.
///
/// Always `language=multi`, Nova-3's code-switching mode:
/// `detect_language` picks one language for the whole take, and a
/// Hindi-English take came back as a few English words.
///
/// `ogg` is the same audio as an Ogg Opus file, sent instead of the WAV: an
/// eighth of the size, and what Clipy sends its engines for uploaded
/// recordings too.
pub(crate) fn transcribe_clipy(
    input: &AudioInput,
    token: &str,
    base_url: &str,
    keyterms: &[String],
    ogg: Option<&[u8]>,
) -> Result<Transcript> {
    let url = join_url(base_url, "api/stt/v1/listen");
    let mut query: Vec<(&str, &str)> = vec![
        ("smart_format", "true"),
        ("punctuate", "true"),
        ("utterances", "true"),
        ("language", "multi"),
    ];
    query.extend(
        clipy_keyterms(keyterms)
            .into_iter()
            .map(|term| ("keyterm", term)),
    );
    let http = client_connecting_within(Duration::from_secs(10))?;
    let send = |kind: &str, audio: &dyn Fn() -> Vec<u8>| {
        request_json_retrying_clipy(input.cancel, || {
            let audio = audio();
            Ok(http
                .post(&url)
                .query(&query)
                .timeout(clipy_timeout(audio.len()))
                .header("Authorization", format!("Bearer {token}"))
                .header("Content-Type", kind)
                .body(upload_body(audio, input.cancel)))
        })
    };
    let compressed = ogg.map(|ogg| send("audio/ogg", &|| ogg.to_vec()));
    let raw = match compressed {
        Some(Ok(raw)) => raw,
        Some(Err((status, error))) if !worth_sending_as_wav(status) => return Err(error),
        _ => send("audio/wav", &|| input.wav()).map_err(|(_, error)| error)?,
    };
    parse(
        raw,
        input,
        CLIPY_PROVIDER,
        engine_name(CLIPY_PROVIDER, Some(PROVIDER)),
    )
}

const CLIPY_PROVIDER: &str = "Clipy";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_to_clipy_ends_in_minutes_not_an_hour() {
        // Ten minutes of speech, compressed; then 45 as WAV, the most one
        // request carries.
        assert!(clipy_timeout(2_400_000) < Duration::from_secs(200));
        let largest = clipy_timeout(45 * 60 * 32_000);
        assert!(largest > Duration::from_secs(900) && largest < Duration::from_secs(1_600));
    }
}

fn parse(
    raw: serde_json::Value,
    input: &AudioInput,
    provider: &str,
    engine: String,
) -> Result<Transcript> {
    let parsed: Answer = serde_json::from_value(raw)
        .map_err(|_| ProviderError::new(provider, Some(200), Some("unexpected answer shape")))?;
    let channel = parsed.results.channels.and_then(|c| c.into_iter().next());
    // Deepgram's detected_language is already a bare ISO 639-1 code in
    // practice, but normalize it the same way every other provider's value
    // is, so a region tag or unexpected case still comes out clean.
    let heard_most = channel
        .as_ref()
        .and_then(|c| c.alternatives.as_ref())
        .and_then(|a| a.first())
        .and_then(|a| a.languages.as_ref())
        .and_then(|l| l.first())
        .map(String::as_str);
    let language = super::language::language_code(
        channel
            .as_ref()
            .and_then(|c| c.detected_language.as_deref())
            .or(heard_most),
    );
    let segments: Vec<RelativeSegment> = match parsed.results.utterances {
        Some(u) if !u.is_empty() => u
            .into_iter()
            .map(|u| RelativeSegment {
                start: u.start,
                end: u.end,
                text: u.transcript,
            })
            .collect(),
        _ => {
            let words: Vec<TimedWord> = channel
                .and_then(|c| c.alternatives)
                .and_then(|a| a.into_iter().next())
                .and_then(|a| a.words)
                .unwrap_or_default()
                .into_iter()
                .map(|w| TimedWord {
                    start: w.start,
                    end: w.end,
                    text: w.punctuated_word.unwrap_or(w.word),
                })
                .collect();
            group_words_for_language(&words, language.as_deref(), None)
        }
    };
    Ok(Transcript {
        segments: to_timeline_within(segments, input.duration_sec()),
        engine,
        language,
        gaps: Vec::new(),
    })
}
