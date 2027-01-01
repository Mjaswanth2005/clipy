//! Editing a local recording on this computer: trim it, take out the pauses
//! and the "um"s, and save the result as a new recording.
//!
//! There is one list of cuts, whoever made it. The sound (`sound`) and the
//! downloaded speech model (`words`) propose some, the person changes them,
//! and `save` writes what is left. The original is never touched, so an edit
//! can be done again and nothing can be lost; and because the new recording
//! has its own folder, nothing that was cut is left in what somebody sends.
//!
//! Nothing here goes online, with one exception that the person asks for each
//! time: told what to cut in words, their own model (Claude Code, Codex or the
//! one chosen for Do) gets the transcript. Never a Clipy server, and never the
//! video.
//!
//! An agent can also take part in the edit that is open (`live`): the person
//! gives it that recording (`hand_over`), and it runs this app as a command
//! (`client`).

mod aac;
mod ask;
mod camera;
mod captions;
mod copy;
pub(crate) mod client;
mod flags;
pub(crate) mod hand_over;
pub(crate) mod live;
mod look;
mod music;
mod plan;
mod remap;
mod render;
mod sound;
mod words;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clipy_local_act::PlannerConfig;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Runtime};

use crate::act::settings::{Destination, DestinationKind};
use camera::Camera;
use look::Look;
use music::{Bed, Music, Volume};
use plan::{Plan, Span};
use sound::Heard;
use words::Word;

/// What was cut, beside the edited recording.
const FILE: &str = "edit.json";
/// The folder an edit is built in, next to the recordings. The library only
/// lists folders with a `status.json`, which comes last.
const UNFINISHED: &str = ".clipy-edit-";
const EVENT_PROGRESS: &str = "local-edit-progress";
/// Columns in the picture of the sound: ten for each second, as long as that
/// stays a picture and not a file.
const MAX_PEAKS: usize = 6_000;
/// A click is shown whole: the pointer arriving, and what it opened.
const BEFORE_CLICK_MS: u64 = 300;
const AFTER_CLICK_MS: u64 = 700;
/// An "um" is cut close beside a click, but never with the click inside it.
const BESIDE_CLICK_MS: u64 = 100;
/// What is left of a pause once the clicks in it stay.
const MIN_REST_MS: u64 = 250;

/// Files that say where a recording's data went. They stay true of the
/// edited copy, whose transcript came the same way.
const STATEMENTS: [&str; 7] = [
    "act-run.json",
    "disclosure.json",
    "guest-take",
    "keep",
    "on-device-take",
    "own-key-transcription.json",
    "sent-to-clipy",
];

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct EditRecord {
    version: u32,
    source_id: String,
    source_duration_ms: u64,
    cuts: Vec<Span>,
    /// Which words of a sentence were cut is a guess somewhere.
    #[serde(default)]
    words_estimated: bool,
    /// What is drawn into the picture, so that it is not drawn twice.
    #[serde(flatten)]
    extras: Extras,
}

/// What an edit can add to the picture and the sound.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Extras {
    captions: bool,
    zoom: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    music: Option<Music>,
}

impl Extras {
    const fn any(&self) -> bool {
        self.captions || self.zoom || self.music.is_some()
    }

    /// What an earlier edit put into this recording.
    fn drawn(dir: &Path) -> Self {
        std::fs::read(dir.join(FILE)).ok().and_then(|b| serde_json::from_slice::<EditRecord>(&b).ok()).unwrap_or_default().extras
    }
}

/// Why something cannot be added to the picture.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Missing {
    /// No words, or no clicks.
    Nothing,
    /// An earlier edit drew it already.
    Drawn,
}

/// Why captions and the zoom cannot be added, `None` where they can.
fn missing(dir: &Path, duration_ms: u64) -> (Option<Missing>, Option<Missing>) {
    let drawn = Extras::drawn(dir);
    let look = Plan::new(&[], duration_ms)
        .and_then(|plan| look(dir, &plan, &super::read_transcript(dir)?.segments, &Extras { captions: true, zoom: true, music: None }));
    let why = |drawn: bool, there: bool| if drawn { Some(Missing::Drawn) } else { (!there).then_some(Missing::Nothing) };
    let (words, clicks) = look.map_or((false, false), |look| (!look.cues.is_empty(), !look.camera.is_still()));
    (why(drawn.captions, words), why(drawn.zoom, clicks))
}

/// What `extras` draw into the edited video. `segments` are on its clock.
fn look(dir: &Path, plan: &Plan, segments: &[Value], extras: &Extras) -> Result<Look> {
    let drawn = Extras::drawn(dir);
    let clicks = if extras.zoom && !drawn.zoom { look::clicks(&super::read_interactions(dir)?, plan) } else { Vec::new() };
    let captions = extras.captions && !drawn.captions;
    let cues = if captions { captions::cues(segments, |text| text.starts_with(super::NARRATION_PREFIX)) } else { Vec::new() };
    Ok(Look { camera: Camera::new(&clicks, plan.edited_ms() as f64), cues })
}

/// The music to mix in. Only a copy that `music::prepare` made in `root`: the
/// screen names it by its path.
fn bed(root: &Path, dir: &Path, plan: &Plan, listened: &Listened, extras: &Extras) -> Result<Option<Bed>> {
    let Some(music) = extras.music.as_ref().filter(|_| Extras::drawn(dir).music.is_none()) else {
        return Ok(None);
    };
    if !music::is_prepared(root, &music.path) {
        bail!(crate::i18n::t("errors.editMusicGone"));
    }
    let volume = Volume::new(&listened.heard, plan);
    Ok(Some(Bed { path: music.path.clone(), volume }))
}

/// What the sound of one recording says, kept while its edit screen is open.
struct Listened {
    heard: Heard,
    /// `None` until the speech model was asked.
    words: Option<Vec<Word>>,
}

struct Remembered {
    dir: PathBuf,
    bytes: u64,
    listened: Arc<Listened>,
}

/// The recording that was looked at last.
static LISTENED: Mutex<Option<Remembered>> = parking_lot::const_mutex(None);
/// Edits under way, by the recording they are made from.
static RUNNING: Mutex<Vec<(String, Arc<AtomicBool>)>> = parking_lot::const_mutex(Vec::new());
/// Held while an edited video is written: one at a time.
static SAVING: Mutex<()> = parking_lot::const_mutex(());

/// Work on `id` that `cancel_local_edit` can stop.
struct Running {
    flag: Arc<AtomicBool>,
}

impl Running {
    fn start(id: &str) -> Self {
        let flag = Arc::new(AtomicBool::new(false));
        RUNNING.lock().push((id.to_string(), flag.clone()));
        Self { flag }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.lock().retain(|(_, flag)| !Arc::ptr_eq(flag, &self.flag));
    }
}

/// Whether an edited video is being written. The updater waits for it.
#[allow(dead_code)]
pub(crate) fn saving() -> bool {
    SAVING.is_locked()
}

/// A finished recording that can be edited, and its length.
fn source<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<(PathBuf, u64)> {
    let dir = super::directory(app, id)?;
    if !dir.join("recording.mp4").is_file() {
        bail!(crate::i18n::t("errors.recordingFileMissing"));
    }
    if !super::library::sealed(&dir) || super::is_recording_processing(app, &dir) {
        bail!(crate::i18n::t("errors.editNotReady"));
    }
    let duration_ms = duration(&dir)?;
    Ok((dir, duration_ms))
}

fn duration(dir: &Path) -> Result<u64> {
    let stated = super::viewer::read_json(&dir.join("metadata.json"))["duration_ms"].as_u64().unwrap_or(0);
    if stated > 0 {
        return Ok(stated);
    }
    Ok((super::media::duration_seconds(&dir.join("recording.mp4"))? * 1000.0) as u64)
}

fn bytes(dir: &Path) -> u64 {
    std::fs::metadata(dir.join("recording.mp4")).map_or(0, |m| m.len())
}

fn remembered(dir: &Path) -> Option<Arc<Listened>> {
    LISTENED
        .lock()
        .as_ref()
        .filter(|r| r.dir == dir && r.bytes == bytes(dir))
        .map(|r| r.listened.clone())
}

fn remember(dir: &Path, listened: Listened) -> Arc<Listened> {
    let listened = Arc::new(listened);
    *LISTENED.lock() = Some(Remembered { dir: dir.to_path_buf(), bytes: bytes(dir), listened: listened.clone() });
    listened
}

fn read_sound(dir: &Path, duration_ms: u64, cancel: &AtomicBool) -> Result<Option<Vec<f32>>> {
    render::SoundReader::mono(&dir.join("recording.mp4"), sound::RATE as u32, duration_ms, cancel)
}

fn listen(dir: &Path, duration_ms: u64, cancel: &AtomicBool) -> Result<Arc<Listened>> {
    if let Some(listened) = remembered(dir) {
        return Ok(listened);
    }
    let pcm = read_sound(dir, duration_ms, cancel)?.unwrap_or_default();
    Ok(remember(dir, Listened { heard: Heard::new(&pcm), words: None }))
}

/// The time around each click, which a cut must not take.
fn clicks(dir: &Path, before_ms: u64, after_ms: u64) -> Vec<Span> {
    let interactions = super::read_interactions(dir).unwrap_or_default();
    let around: Vec<Span> = interactions["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["kind"] == "down")
        .filter_map(|e| e["time_ms"].as_f64().filter(|t| t.is_finite() && *t >= 0.0))
        .map(|t| t as u64)
        .map(|t| Span { start_ms: t.saturating_sub(before_ms), end_ms: t + after_ms })
        .collect();
    plan::normalize(&around, u64::MAX)
}

fn silences(heard: &Heard, clicks: &[Span]) -> Vec<Span> {
    let mut pauses = plan::without(&heard.pauses(), clicks);
    pauses.retain(|p| p.len_ms() >= MIN_REST_MS);
    pauses
}

fn fillers(heard: &Heard, words: &[Word], clicks: &[Span]) -> Vec<Span> {
    let mut cuts = words::filler_cuts(words, heard);
    cuts.retain(|cut| clicks.iter().all(|click| click.overlap_ms(cut) == 0));
    cuts
}

/// Puts the transcript on the edited video's clock. `true` when it had to
/// guess which words of a sentence were cut.
fn move_transcript(transcript: &mut super::Transcript, plan: &Plan, listened: &Listened) -> bool {
    let heard = listened.words.as_deref().unwrap_or_default();
    let (segments, estimated) = remap::segments(&transcript.segments, plan, &listened.heard.speech, heard, |text| {
        text.starts_with(super::NARRATION_PREFIX)
    });
    transcript.segments = segments;
    transcript.gaps = remap::gaps(&transcript.gaps, plan);
    transcript.through_ms = plan.edited_ms();
    estimated
}

/// Makes the edited recording in `temp` from the one in `dir`. Everything but
/// its status, which makes it show up in the library.
#[allow(clippy::too_many_arguments)]
fn build(
    dir: &Path,
    temp: &Path,
    id: &str,
    title: &str,
    plan: &Plan,
    listened: &Listened,
    extras: &Extras,
    music: Option<&Bed>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<()> {
    std::fs::create_dir_all(temp).context("create the edited recording's folder")?;
    // Private before anything is in it, like the folder of any recording. A
    // disk that knows no such permission can still hold one.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = std::fs::set_permissions(temp, std::fs::Permissions::from_mode(0o700)) {
            tracing::warn!("could not make the edited recording's folder private: {error}");
        }
    }
    std::fs::create_dir_all(temp.join("frames")).context("create the edited recording's folder")?;
    let mut transcript = super::read_transcript(dir)?;
    let words_estimated = move_transcript(&mut transcript, plan, listened);
    let look = look(dir, plan, &transcript.segments, extras)?;
    let mut camera = look.camera.clone();
    let was_drawn = Extras::drawn(dir);
    let extras = Extras {
        captions: was_drawn.captions || !look.cues.is_empty(),
        zoom: was_drawn.zoom || !camera.is_still(),
        // Its copy does not last, and says nothing to anybody else.
        music: was_drawn.music.or_else(|| extras.music.clone()).map(|music| Music { path: PathBuf::new(), ..music }),
    };
    let video = temp.join("recording.mp4");
    render::render(&dir.join("recording.mp4"), &video, plan, look, music, cancel, progress)?;

    for name in STATEMENTS {
        if dir.join(name).is_file() {
            std::fs::copy(dir.join(name), temp.join(name)).with_context(|| format!("copy {name}"))?;
        }
    }
    let edited_ms = plan.edited_ms();
    let mut metadata = super::viewer::read_json(&dir.join("metadata.json"));
    if !metadata.is_object() {
        metadata = json!({"mode": "local", "mediaType": "video/mp4"});
    }
    metadata["recording_id"] = json!(id);
    metadata["duration_ms"] = json!(edited_ms);
    metadata["bytes"] = json!(std::fs::metadata(&video)?.len());
    metadata["createdAtMs"] = json!(super::now_ms()?);
    metadata["file_path"] = json!(temp.with_file_name(id).join("recording.mp4"));
    super::write_json(&temp.join("metadata.json"), &metadata)?;
    super::write_json(&temp.join("capture.json"), &metadata)?;

    super::write_json(&temp.join("transcript.json"), &transcript)?;

    let mut interactions = remap::interactions(&super::read_interactions(dir)?, plan);
    look::follow_zoom(&mut interactions, &mut camera);
    if !interactions.is_null() {
        super::write_json(&temp.join("recording.cursor.json"), &interactions)?;
    }
    let marks: Vec<super::NarrationNote> = super::read_agent_marks(dir)
        .into_iter()
        .filter_map(|note| Some(super::NarrationNote { start_ms: plan.place(note.start_ms as f64)? as u64, ..note }))
        .collect();
    if !marks.is_empty() {
        super::save_agent_marks(temp, &marks)?;
    }
    let details = super::read_agent_details(dir);
    super::save_agent_details(
        temp,
        &super::AgentDetails {
            title: super::normalize_title(title).map(super::clamp_title).or(details.title),
            description: details.description,
            // Clipy must not name it after the words of the original.
            named_by_person: true,
        },
    )?;
    super::write_json(
        &temp.join(FILE),
        &EditRecord {
            version: 1,
            source_id: dir.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            source_duration_ms: plan.source_ms,
            cuts: plan.cuts(),
            words_estimated,
            extras,
        },
    )?;

    let (mut moments, selected) = moments(dir, plan);
    point_where_seen(&mut moments, &mut camera);
    super::write_json(&temp.join("moments.json"), &moments)?;
    super::complete(temp, &metadata, &transcript, &interactions, moments, cancel, selected)
}

/// The original's moments at their new times, and whether Clipy had finished
/// picking them.
fn moments(dir: &Path, plan: &Plan) -> (Vec<super::Moment>, bool) {
    let picked: Option<Vec<super::Moment>> =
        std::fs::read(dir.join("moments.json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let partial = std::fs::read_to_string(dir.join("recording.arec"))
        .is_ok_and(|doc| doc.contains(super::SELECTION_UNAVAILABLE_STATUS));
    let selected = picked.is_some() && !partial;
    let edited_ms = plan.edited_ms();
    let mut moved: Vec<super::Moment> = picked
        .unwrap_or_default()
        .into_iter()
        .filter_map(|moment| {
            let at = plan.place(moment.timestamp_ms as f64)?.round() as u64;
            // A gesture that ends in a cut is shown just before it.
            let frame_at_ms = moment.frame_at_ms.map(|frame| {
                let frame = frame as f64;
                let place = plan.place(frame).unwrap_or_else(|| (plan.place_or_seam(frame) - 1.0).max(0.0));
                place.round() as u64
            });
            Some(super::Moment { timestamp_ms: at.min(edited_ms), frame_at_ms, ..moment })
        })
        .collect();
    // Two moments can only share a time if a frame's file is to be shared.
    moved.dedup_by_key(|moment| moment.timestamp_ms);
    if moved.is_empty() {
        moved = super::overview_moments(edited_ms);
    }
    (moved, selected)
}

/// A moment says where the pointer was in its frame, so a zoomed frame moves
/// it. Where the zoom left the pointer out there is no place to give.
fn point_where_seen(moments: &mut [super::Moment], camera: &mut Camera) {
    for moment in moments {
        if let (Some(x), Some(y)) = (moment.x, moment.y) {
            let seen = camera.at(moment.frame_at() as f64).shows(x, y);
            (moment.x, moment.y) = seen.map_or((None, None), |(x, y)| (Some(x), Some(y)));
        }
    }
}

/// Says in the AREC that this is an edited copy, for whoever reads it.
pub(super) fn arec_line(dir: &Path) -> String {
    let Some(edit) = std::fs::read(dir.join(FILE)).ok().and_then(|b| serde_json::from_slice::<EditRecord>(&b).ok())
    else {
        return String::new();
    };
    let cut_ms: u64 = edit.cuts.iter().map(Span::len_ms).sum();
    let estimated = if edit.words_estimated {
        " Which words beside a cut are still heard is an estimate; check recording.mp4 there."
    } else {
        ""
    };
    let captions = if edit.extras.captions { " The captions in the picture were added by the edit." } else { "" };
    let zoom = if edit.extras.zoom { " The picture zooms in around clicks; pointer positions are where the zoomed picture shows them." } else { "" };
    let music = if edit.extras.music.is_some() { " The music under the sound was added by the edit." } else { "" };
    format!(
        "- Edited copy: {} cut out of the original video, {cut_ms} ms in all. Every time in this document is the edited video's.{estimated}{captions}{zoom}{music}\n",
        if edit.cuts.len() == 1 { "1 part was".to_string() } else { format!("{} parts were", edit.cuts.len()) },
    )
}

fn save<R: Runtime>(app: &AppHandle<R>, id: &str, cuts: &[Span], extras: &Extras, title: &str, cancel: &AtomicBool) -> Result<String> {
    if crate::tray::capture_in_progress(app) {
        bail!(crate::i18n::t("errors.editWhileRecording"));
    }
    let Some(_one) = SAVING.try_lock() else {
        bail!(crate::i18n::t("errors.editAlreadySaving"));
    };
    let (dir, duration_ms) = source(app, id)?;
    let Ok(plan) = Plan::new(cuts, duration_ms) else {
        bail!(crate::i18n::t("errors.editTooShort"));
    };
    let listened = listen(&dir, duration_ms, cancel)?;
    let root = crate::recordings_location::prepare_root(app, crate::recordings_location::LOCAL_FOLDER)?;
    let music = bed(&root, &dir, &plan, &listened, extras)?;
    remove_unfinished(&root);
    let new_id = crate::types::new_recording_id();
    let temp = root.join(format!("{UNFINISHED}{new_id}"));
    let mut last = -1.0;
    let mut progress = |share: f64| {
        // A new recording comes first: the encoder and the disk are its.
        while crate::tray::capture_in_progress(app) && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        // The frames and the document after the video take a moment too.
        let share = share * 0.97;
        if share - last >= 0.01 {
            last = share;
            let _ = app.emit(EVENT_PROGRESS, json!({"id": id, "progress": share}));
        }
    };
    let built = build(&dir, &temp, &new_id, title, &plan, &listened, extras, music.as_ref(), cancel, &mut progress);
    let target = root.join(&new_id);
    let saved = built.and_then(|()| std::fs::rename(&temp, &target).context("save the edited recording"));
    if let Err(error) = saved {
        let _ = std::fs::remove_dir_all(&temp);
        return Err(error);
    }
    super::write_status(app, &target, "ready", super::ready_message(false), false)?;
    tracing::info!(
        cuts = plan.cuts().len(),
        source_ms = duration_ms,
        edited_ms = plan.edited_ms(),
        "saved an edited copy of a local recording"
    );
    Ok(new_id)
}

/// What an edit left behind when the app quit in the middle of it. Only
/// called while no other edit is being saved.
fn remove_unfinished(root: &Path) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(UNFINISHED) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EditDto {
    duration_ms: u64,
    /// How loud each part of the recording is, 0 to 100. Empty without sound.
    peaks: Vec<u8>,
    silences: Vec<Span>,
    /// A downloaded speech model can find the "um"s.
    finds_fillers: bool,
    /// Why captions cannot be added. `None`: they can.
    no_captions: Option<Missing>,
    no_zoom: Option<Missing>,
    /// It has music from an earlier edit.
    has_music: bool,
    next_change: u64,
    /// Whose model can be told what to cut, and whether it runs here.
    ai: Option<AiDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AiDto {
    name: String,
    on_this_computer: bool,
}

/// What the model answered, on the recording's own clock.
#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnswerDto {
    cut: Vec<Span>,
    keep: Vec<Span>,
    silences: Option<bool>,
    fillers: Option<bool>,
    captions: Option<bool>,
    zoom: Option<bool>,
    /// Absent: as it is. `None` inside: take it off.
    #[serde(skip_serializing_if = "Option::is_none")]
    music: Option<Option<Music>>,
    say: Option<String>,
    /// Take the last change back, and nothing else.
    undo: bool,
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))
}

/// Everything the edit screen needs to open: the picture of the sound and the
/// pauses in it.
#[tauri::command]
pub(crate) async fn read_local_edit(app: AppHandle, id: String) -> Result<EditDto, String> {
    blocking(move || {
        let (dir, duration_ms) = source(&app, &id)?;
        let running = Running::start(&id);
        let listened = listen(&dir, duration_ms, &running.flag)?;
        let heard = &listened.heard;
        let finds_fillers = !heard.speech.is_empty() && word_model(&app, &dir).is_some();
        let (no_captions, no_zoom) = missing(&dir, duration_ms);
        Ok(EditDto {
            no_captions,
            no_zoom,
            has_music: Extras::drawn(&dir).music.is_some(),
            next_change: live::next_change(&id),
            duration_ms,
            peaks: heard.peaks((duration_ms / 100).clamp(600, MAX_PEAKS as u64) as usize),
            silences: silences(heard, &clicks(&dir, BEFORE_CLICK_MS, AFTER_CLICK_MS)),
            finds_fillers,
            ai: thinker(&app).map(|(_, to)| AiDto {
                name: to.called().to_string(),
                on_this_computer: to.kind == DestinationKind::ThisComputer,
            }),
        })
    })
    .await
}

/// The model to listen with, and whether the recording is in English.
fn word_model<R: Runtime>(app: &AppHandle<R>, dir: &Path) -> Option<(crate::transcription_models::ChosenModel, bool)> {
    let language = super::read_transcript(dir).ok().and_then(|t| t.language);
    let model = crate::transcription_models::word_model(app, language.as_deref())?;
    let english = language.map_or(model.english_only(), |l| l.to_ascii_lowercase().starts_with("en"));
    Some((model, english))
}

/// Every word and when it was said, from the downloaded speech model.
fn listen_for_words<R: Runtime>(app: &AppHandle<R>, dir: &Path, duration_ms: u64, cancel: &AtomicBool) -> Result<Arc<Listened>> {
    let listened = listen(dir, duration_ms, cancel)?;
    if listened.words.is_some() {
        return Ok(listened);
    }
    let (model, english) = word_model(app, dir).context("No speech model is downloaded")?;
    let pcm = read_sound(dir, duration_ms, cancel)?.unwrap_or_default();
    let words = crate::transcription_models::words(model, &pcm, cancel)
        .map_err(anyhow::Error::msg)?
        .into_iter()
        .map(|(text, start_ms, end_ms)| Word::new(start_ms, end_ms, text, english))
        .collect();
    Ok(remember(dir, Listened { heard: Heard::new(&pcm), words: Some(words) }))
}

/// The person's own model: the one that Do uses, or else Claude Code or Codex
/// when one of them is on this computer.
fn thinker(app: &AppHandle) -> Option<(PlannerConfig, Destination)> {
    let stored = crate::act::settings::load(app);
    let backup = crate::act::settings::chosen_backup(app, &stored);
    std::iter::once(crate::act::settings::chosen_planner(app, &stored))
        .chain(backup)
        .chain(crate::act::settings::plans(app, &stored))
        .flatten()
        .find(|(config, _)| clipy_local_act::can_ask(config))
}

/// Asks the person's own model what to cut and turns its answer into cuts.
/// It gets the words of the transcript and their times, never the video or
/// its sound. Nothing is cut yet: the edit screen shows it first.
#[tauri::command]
pub(crate) async fn ask_local_edit(app: AppHandle, id: String, wish: String, cuts: Vec<Span>) -> Result<AnswerDto, String> {
    blocking(move || {
        let (dir, duration_ms) = source(&app, &id)?;
        let running = Running::start(&id);
        let (config, to) = thinker(&app).with_context(|| crate::i18n::t("errors.editNoAi"))?;
        let mut listened = listen(&dir, duration_ms, &running.flag)?;
        let lines = ask::lines(&super::read_transcript(&dir)?.segments);
        let question = ask::question(&wish, &lines, &cuts, duration_ms).map_err(anyhow::Error::msg)?;
        if let Some(recipient) = to.recipient() {
            super::record_edit_recipient(&dir, recipient)?;
        }
        let silences = silences(&listened.heard, &clicks(&dir, BEFORE_CLICK_MS, AFTER_CLICK_MS));
        let mut again = String::new();
        for _ in 0..2 {
            let answer = clipy_local_act::ask(&config, ask::RULES.into(), format!("{question}{again}"), &running.flag)
                .map_err(anyhow::Error::msg)?;
            let read = ask::read(&answer).map(ask::Ask::without_a_file).ok_or_else(|| "That was not the JSON object.".to_string());
            if read.as_ref().is_ok_and(ask::Ask::needs_words) && listened.words.is_none() && word_model(&app, &dir).is_some() {
                listened = listen_for_words(&app, &dir, duration_ms, &running.flag)?;
            }
            let recording = ask::Recording {
                lines: &lines,
                heard: &listened.heard,
                words: listened.words.as_deref().unwrap_or_default(),
                silences: &silences,
                duration_ms,
            };
            match read.and_then(|ask| answered(&ask, &recording, &cuts)) {
                Ok(answer) => return Ok(answer),
                Err(error) => again = format!("\n\nYou answered:\n{}\n\nThat cannot be done: {error} Answer again, with the whole JSON object.", answer.trim()),
            }
        }
        bail!(crate::i18n::t("errors.editAiMisread"))
    })
    .await
}

/// `now`: what is cut already.
fn answered(ask: &ask::Ask, recording: &ask::Recording, now: &[Span]) -> Result<AnswerDto, String> {
    let only_undo = ask::Ask { undo: true, say: ask.say.clone(), ..ask::Ask::default() };
    if ask.undo && *ask != only_undo {
        return Err("\"undo\" goes alone, with \"say\" and nothing else.".into());
    }
    let cut = recording.cuts(ask)?;
    let pauses = if ask.silences == Some(true) { recording.silences } else { &[] };
    let gone = [now, &cut, pauses].concat();
    Ok(AnswerDto {
        keep: recording.back(&ask.keep, &gone)?,
        cut,
        silences: ask.silences,
        fillers: ask.ums,
        captions: ask.captions,
        zoom: ask.zoom,
        // An agent's file is added by who asked for it.
        music: ask.no_music().then_some(None),
        say: ask.say.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(300).collect()),
        undo: ask.undo,
    })
}

/// Listens to the recording with the downloaded speech model for "um" and
/// "uh". Takes a few seconds for each minute.
#[tauri::command]
pub(crate) async fn find_local_edit_fillers(app: AppHandle, id: String) -> Result<Vec<Span>, String> {
    blocking(move || {
        let (dir, duration_ms) = source(&app, &id)?;
        let running = Running::start(&id);
        let listened = listen_for_words(&app, &dir, duration_ms, &running.flag)?;
        let clicks = clicks(&dir, BESIDE_CLICK_MS, BESIDE_CLICK_MS);
        Ok(fillers(&listened.heard, listened.words.as_deref().unwrap_or_default(), &clicks))
    })
    .await
}

/// The recording an agent names by its `recording.arec` or its folder. Only
/// one of this app's own: the path is compared, never opened.
fn named<R: Runtime>(app: &AppHandle<R>, path: &str) -> Result<String> {
    let path = Path::new(path.trim());
    let folder = if path.extension().is_some() { path.parent().unwrap_or(path) } else { path };
    let id = folder.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
    let ours = super::directory(app, &id).ok().and_then(|dir| dir.canonicalize().ok());
    if ours.is_none() || ours != folder.canonicalize().ok() {
        bail!(NOT_OURS);
    }
    Ok(id)
}

/// The bridge's error code for this is `not_found`: the other Clipy app may
/// have it.
pub(crate) const NOT_OURS: &str = "This is not a recording that this app keeps on this computer.";

/// What an agent needs to choose cuts: the numbered lines, the pauses and
/// whether the "um"s can be found.
pub(crate) async fn read_for_agent(app: AppHandle, path: String) -> Result<Value, String> {
    blocking(move || {
        let id = named(&app, &path)?;
        let (dir, duration_ms) = source(&app, &id)?;
        let running = Running::start(&id);
        let listened = listen(&dir, duration_ms, &running.flag)?;
        let silences = silences(&listened.heard, &clicks(&dir, BEFORE_CLICK_MS, AFTER_CLICK_MS));
        let lines: Vec<Value> = ask::lines(&super::read_transcript(&dir)?.segments)
            .iter()
            .enumerate()
            .map(|(i, line)| json!({"line": i + 1, "seconds": seconds(&line.span), "text": line.text}))
            .collect();
        let (no_captions, no_zoom) = missing(&dir, duration_ms);
        Ok(json!({
            "id": id,
            "title": super::read_agent_details(&dir).title,
            "durationSeconds": duration_ms as f64 / 1000.0,
            "lines": lines,
            "silences": silences.iter().map(seconds).collect::<Vec<_>>(),
            "canCaption": no_captions.is_none(),
            "canZoom": no_zoom.is_none(),
            "findsUms": !listened.heard.speech.is_empty() && word_model(&app, &dir).is_some(),
        }))
    })
    .await
}

fn seconds(span: &Span) -> [f64; 2] {
    [span.start_ms as f64 / 1000.0, span.end_ms as f64 / 1000.0]
}

/// The sound of a recording, and its words when what an agent wants needs them.
fn listened_for<R: Runtime>(app: &AppHandle<R>, dir: &Path, ask: &ask::Ask, duration_ms: u64, cancel: &AtomicBool) -> Result<Arc<Listened>> {
    let ums = ask.ums == Some(true);
    let model = word_model(app, dir).is_some();
    if ums && !model {
        bail!("Finding the ums needs a speech model. The person can download one in {} Settings, Transcription.", crate::edition::APP_NAME);
    }
    if ums || (ask.needs_words() && model) {
        listen_for_words(app, dir, duration_ms, cancel)
    } else {
        listen(dir, duration_ms, cancel)
    }
}

/// Tells an agent why the captions or the zoom it wants cannot be added.
fn can_draw(dir: &Path, duration_ms: u64, ask: &ask::Ask) -> Result<()> {
    let (no_captions, no_zoom) = missing(dir, duration_ms);
    for (wanted, missing, what, needs) in
        [(ask.captions, no_captions, "captions", "a transcript"), (ask.zoom, no_zoom, "the click zoom", "clicks with their place on screen")]
    {
        match missing.filter(|_| wanted == Some(true)) {
            Some(Missing::Nothing) => bail!("This recording has no {needs}, so {what} cannot be added."),
            Some(Missing::Drawn) => bail!("This recording has {what} already."),
            None => {}
        }
    }
    Ok(())
}

/// Makes the cuts an agent asks for, on this computer, and saves the result as
/// a new recording. `try_only`: says what would go and saves nothing.
pub(crate) async fn edit_for_agent(
    app: AppHandle,
    path: String,
    wish: Value,
    title: Option<String>,
    try_only: bool,
) -> Result<Value, String> {
    blocking(move || {
        let id = named(&app, &path)?;
        let ask: ask::Ask = serde_json::from_value(wish).context("The edit is not in the form that `clipy edit --help` shows")?;
        if ask.undo {
            bail!("There is nothing to undo: every edit makes a new recording and leaves the original as it is. Edit the original again.");
        }
        let (dir, duration_ms) = source(&app, &id)?;
        let running = Running::start(&id);
        let ums = ask.ums == Some(true);
        let listened = listened_for(&app, &dir, &ask, duration_ms, &running.flag)?;
        let lines = ask::lines(&super::read_transcript(&dir)?.segments);
        let words = listened.words.as_deref().unwrap_or_default();
        let silences = silences(&listened.heard, &clicks(&dir, BEFORE_CLICK_MS, AFTER_CLICK_MS));
        let recording = ask::Recording { lines: &lines, heard: &listened.heard, words, silences: &silences, duration_ms };
        let mut cuts = recording.cuts(&ask).map_err(anyhow::Error::msg)?;
        if ask.silences == Some(true) {
            cuts.extend_from_slice(&silences);
        }
        if ums {
            cuts.extend(fillers(&listened.heard, words, &clicks(&dir, BESIDE_CLICK_MS, BESIDE_CLICK_MS)));
        }
        let cuts = plan::normalize(&cuts, duration_ms);
        let keep = recording.back(&ask.keep, &cuts).map_err(anyhow::Error::msg)?;
        let cuts = plan::without(&cuts, &keep);
        let Ok(plan) = Plan::new(&cuts, duration_ms) else {
            bail!(crate::i18n::t("errors.editTooShort"));
        };
        let mut result = json!({
            "sourceId": id,
            "sourceSeconds": duration_ms as f64 / 1000.0,
            "durationSeconds": plan.edited_ms() as f64 / 1000.0,
            "cuts": plan.cuts().iter().map(seconds).collect::<Vec<_>>(),
            "saved": false,
        });
        let music = ask.music_file().map(|file| add_music(&app, &dir, file, &running.flag)).transpose()?;
        let extras = Extras { captions: ask.captions == Some(true), zoom: ask.zoom == Some(true), music };
        can_draw(&dir, duration_ms, &ask)?;
        result["captions"] = json!(extras.captions);
        result["zoom"] = json!(extras.zoom);
        result["music"] = json!(extras.music.as_ref().map(|music| &music.name));
        if try_only || (plan.changes_nothing() && !extras.any()) {
            return Ok(result);
        }
        let title = title.unwrap_or_else(|| edited_title(&super::read_agent_details(&dir).title.unwrap_or_default()));
        let new_id = save(&app, &id, &plan.cuts(), &extras, &title, &running.flag)?;
        let made = super::directory(&app, &new_id)?;
        result["saved"] = json!(true);
        result["id"] = json!(new_id);
        result["title"] = json!(super::read_agent_details(&made).title);
        result["arecPath"] = json!(made.join("recording.arec"));
        result["videoPath"] = json!(made.join("recording.mp4"));
        result["openUrl"] = json!(format!("{}://local/{new_id}", crate::edition::DEEP_LINK_SCHEME));
        Ok(result)
    })
    .await
}

/// As the edit screen names it (`editedTitle` in `localEdit.ts`).
fn edited_title(title: &str) -> String {
    let label = crate::i18n::t("localEdit.titleSuffix");
    if title.trim_end().ends_with(label.trim()) || title.trim().is_empty() {
        title.to_string()
    } else {
        format!("{title}{label}")
    }
}

/// The captions, the camera and the music of an edit, for the edit screen to show while
/// it plays. On the edited video's clock.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LookDto {
    captions: Vec<captions::Cue>,
    /// The height of the letters, as a part of the picture's width.
    letters: f32,
    /// When, then the left, the top and the size of what is seen, as parts of
    /// the picture. In between it moves evenly.
    camera: Vec<[f64; 4]>,
    music: Option<MusicDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MusicDto {
    /// It starts again after this.
    length_ms: f64,
    volume: Volume,
}

/// How often the preview gets the camera's place while it moves.
const CAMERA_STEP_MS: f64 = 50.0;

#[tauri::command]
pub(crate) async fn look_local_edit(app: AppHandle, id: String, cuts: Vec<Span>, extras: Extras) -> Result<LookDto, String> {
    blocking(move || {
        let (dir, duration_ms) = source(&app, &id)?;
        let running = Running::start(&id);
        let Ok(plan) = Plan::new(&cuts, duration_ms) else {
            bail!(crate::i18n::t("errors.editTooShort"));
        };
        let listened = listen(&dir, duration_ms, &running.flag)?;
        let mut transcript = super::read_transcript(&dir)?;
        move_transcript(&mut transcript, &plan, &listened);
        let look = look(&dir, &plan, &transcript.segments, &extras)?;
        let root = crate::recordings_location::prepare_root(&app, crate::recordings_location::LOCAL_FOLDER)?;
        let bed = bed(&root, &dir, &plan, &listened, &extras)?;
        let letters = if look.cues.is_empty() {
            0.0
        } else {
            let (width, height) = render::size(&dir.join("recording.mp4"))?;
            look::letter_size(width, height) / width as f32
        };
        Ok(LookDto {
            captions: look.cues,
            letters,
            camera: keys(look.camera, plan.edited_ms() as f64),
            music: bed.map(|bed| Ok::<_, anyhow::Error>(MusicDto { length_ms: music::length_ms(&bed.path)?, volume: bed.volume })).transpose()?,
        })
    })
    .await
}

fn keys(mut camera: Camera, edited_ms: f64) -> Vec<[f64; 4]> {
    let mut out = Vec::new();
    let mut ms = 0.0;
    loop {
        let view = camera.at(ms);
        out.push([ms, view.x, view.y, view.size]);
        ms = if camera.moves_at(ms) {
            ms + CAMERA_STEP_MS
        } else {
            let Some(start) = camera.next_start(ms) else { break };
            // Still until then.
            out.push([start - 1.0, view.x, view.y, view.size]);
            start
        };
        if ms >= edited_ms {
            break;
        }
    }
    out
}

/// Makes the copy of a music file that goes under this recording.
fn add_music<R: Runtime>(app: &AppHandle<R>, dir: &Path, file: &Path, cancel: &AtomicBool) -> Result<Music> {
    if Extras::drawn(dir).music.is_some() {
        bail!("This recording has music already.");
    }
    let root = crate::recordings_location::prepare_root(app, crate::recordings_location::LOCAL_FOLDER)?;
    music::prepare(file, &root, cancel)
}

/// Asks for a music file. `None`: the person chose none.
#[tauri::command]
pub(crate) async fn choose_local_edit_music(app: AppHandle, window: tauri::WebviewWindow, id: String) -> Result<Option<Music>, String> {
    use tauri_plugin_dialog::DialogExt;
    blocking(move || {
        let (dir, _) = source(&app, &id)?;
        let mut dialog = app.dialog().file().set_parent(&window).add_filter(crate::i18n::t("localEdit.musicFiles"), &music::KINDS);
        if let Ok(folder) = tauri::Manager::path(&app).audio_dir() {
            dialog = dialog.set_directory(folder);
        }
        let Some(file) = dialog.blocking_pick_file().and_then(|file| file.into_path().ok()) else {
            return Ok(None);
        };
        let running = Running::start(&id);
        add_music(&app, &dir, &file, &running.flag).map(Some)
    })
    .await
}

/// Saves what the cuts leave as a new recording and returns its id.
#[tauri::command]
pub(crate) async fn save_local_edit(app: AppHandle, id: String, cuts: Vec<Span>, extras: Extras, title: String) -> Result<String, String> {
    blocking(move || {
        let running = Running::start(&id);
        save(&app, &id, &cuts, &extras, &title, &running.flag)
    })
    .await
}

/// Stops whatever is being worked out or saved for this recording.
#[tauri::command]
pub(crate) fn cancel_local_edit(id: String) {
    for (_, flag) in RUNNING.lock().iter().filter(|(running, _)| *running == id) {
        flag.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests;
