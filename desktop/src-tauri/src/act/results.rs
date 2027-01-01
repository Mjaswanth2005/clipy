//! Sends a script's result to the page on Clipy where a person keeps their
//! test scripts, when they press the button on its card or switched that on in
//! Settings: the steps, what came of each, and the recording.
//!
//! What must not leave this computer is taken out before
//! (`clipy_local_act::to_share`): a saved login, its username included, and
//! any password. A run that used a saved login sends no recording, where its
//! username is to be seen. Clipy Local has no such page.

use std::path::Path;

use clipy_local_act::{to_share, Shared, StaysHere};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use super::*;

/// The last runs, so that a button pressed late still finds its own.
const KEPT: usize = 8;
/// Somebody can be recording, or another recording can be on its way.
const BUSY_WAIT: Duration = Duration::from_secs(15 * 60);
const TRY_AGAIN: Duration = Duration::from_secs(5);

/// Whether the card of a run that ended offers to send its result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Sending {
    #[default]
    No,
    Offer,
    /// It is sent without being asked, as in Settings.
    Always,
}

struct Kept {
    run: u64,
    body: Value,
    /// None: it is still being added to the library.
    recording: Option<Recording>,
    sent: bool,
    /// What became of the recording on its way to the page.
    way: Way,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    /// Not begun, or it failed: sending it again tries it again.
    Open,
    Going,
    Done,
}

#[derive(Clone, Debug, PartialEq)]
enum Recording {
    Here(String),
    /// In the words of the page.
    None(&'static str),
}

static RUNS: Mutex<Vec<Kept>> = parking_lot::const_mutex(Vec::new());

/// What the page gets of a run, but its recording.
fn body(shared: &Shared, mark: &str, title: &str, run: &str, ran_at: &str) -> Value {
    let title: String = title.trim().chars().take(200).collect();
    json!({
        "scriptId": mark,
        "runId": run,
        "title": if title.is_empty() { "Script" } else { &title },
        "steps": shared.steps,
        "durationMs": shared.duration_ms,
        "ranAt": ran_at,
    })
}

fn no_video(shared: &Shared, has_video: bool) -> Option<Recording> {
    match shared.stays_here {
        Some(StaysHere::Login) => Some(Recording::None("login")),
        Some(StaysHere::Password) => Some(Recording::None("password")),
        None if !has_video => Some(Recording::None("off")),
        None => None,
    }
}

/// A run of a script ended. `mark`: the same for the same steps.
pub(super) fn ended(app: &AppHandle, run: u64, mark: &str, title: &str, folder: &Path, has_video: bool, stopped: bool) -> Sending {
    if !crate::edition::CLOUD {
        return Sending::No;
    }
    let results = std::fs::read(folder.join("results.json")).ok();
    let Some(results) = results.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) else {
        return Sending::No;
    };
    // Without them it is not known what has to be taken out.
    let Some(usernames) = logins::usernames(app) else {
        return Sending::No;
    };
    let Some(shared) = to_share(&results, &usernames) else {
        return Sending::No;
    };
    let title = clipy_local_act::Names::new(&usernames).hide(title);
    let id: String = uuid::Uuid::new_v4().simple().to_string();
    let now = time::OffsetDateTime::now_utc();
    let Ok(ran_at) = now.format(&time::format_description::well_known::Rfc3339) else {
        return Sending::No;
    };
    let mut runs = RUNS.lock();
    if runs.len() >= KEPT {
        runs.remove(0);
    }
    runs.push(Kept {
        run,
        body: body(&shared, mark, &title, &id, &ran_at),
        recording: no_video(&shared, has_video),
        sent: false,
        way: Way::Open,
    });
    // One that the person stopped is no result to keep by itself.
    match settings::load(app).send_results && !stopped {
        true => Sending::Always,
        false => Sending::Offer,
    }
}

/// Its recording is in the library, or could not be added.
pub(super) fn recorded(app: &AppHandle, run: u64, recording: Option<String>) {
    let sent = {
        let mut runs = RUNS.lock();
        let Some(kept) = runs.iter_mut().find(|kept| kept.run == run) else {
            return;
        };
        // It was known before that none is sent, and the page knows it too.
        if kept.recording.is_some() {
            return;
        }
        kept.recording = Some(match recording {
            Some(id) => Recording::Here(id),
            None => Recording::None("off"),
        });
        kept.sent
    };
    if sent {
        follow(app, run);
    }
}

/// Sends it, and gives the address of its page. The recording follows by
/// itself.
pub(super) async fn send(app: &AppHandle, run: u64) -> Result<String, String> {
    let gone = || t("errors.doNoResult");
    let mut first = {
        let runs = RUNS.lock();
        let kept = runs.iter().find(|kept| kept.run == run).ok_or_else(gone)?;
        let mut body = kept.body.clone();
        if let Some(Recording::None(why)) = kept.recording {
            body["noVideo"] = json!(why);
        }
        body
    };
    let page = post(app, &mut first).await?;
    let ready = {
        let mut runs = RUNS.lock();
        let kept = runs.iter_mut().find(|kept| kept.run == run);
        kept.is_some_and(|kept| {
            kept.sent = true;
            is_news(kept.recording.as_ref(), kept.way, &first)
        })
    };
    if ready {
        follow(app, run);
    }
    Ok(page)
}

/// Is there something about the recording that this result did not say?
fn is_news(recording: Option<&Recording>, way: Way, sent: &Value) -> bool {
    match recording {
        Some(Recording::Here(_)) => way == Way::Open,
        Some(Recording::None(_)) => sent["noVideo"].is_null(),
        None => false,
    }
}

/// The recording goes after the result, once both are there, or the word that
/// there is none.
fn follow(app: &AppHandle, run: u64) {
    let found = {
        let mut runs = RUNS.lock();
        let kept = runs.iter_mut().find(|kept| kept.run == run && kept.way == Way::Open);
        kept.and_then(|kept| {
            let recording = kept.recording.clone()?;
            kept.way = Way::Going;
            Some((kept.body.clone(), recording))
        })
    };
    let Some((mut body, recording)) = found else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let id = match recording {
            Recording::Here(id) => id,
            Recording::None(why) => {
                body["noVideo"] = json!(why);
                let sent = post(&app, &mut body).await;
                on_its_way(run, |kept| kept.way = after(sent.is_ok()));
                return;
            }
        };
        // One that is there already only has to be named.
        let uploaded = match body["recordingId"].as_str() {
            Some(public_id) => Ok(public_id.to_string()),
            None => upload(&app, &id, body["title"].as_str().unwrap_or_default()).await,
        };
        let sent = match uploaded {
            Ok(public_id) => {
                body["recordingId"] = json!(public_id);
                on_its_way(run, |kept| kept.body["recordingId"] = json!(public_id));
                post(&app, &mut body).await.map(drop)
            }
            Err(message) => {
                body["noVideo"] = json!("off");
                let _ = post(&app, &mut body).await;
                Err(message)
            }
        };
        on_its_way(run, |kept| kept.way = after(sent.is_ok()));
        if let Err(message) = sent {
            notify(&app, &t_with("errors.doRecordingNotSent", &[("reason", message.as_str())]));
        }
    });
}

fn after(arrived: bool) -> Way {
    match arrived {
        true => Way::Done,
        false => Way::Open,
    }
}

fn on_its_way(run: u64, change: impl FnOnce(&mut Kept)) {
    if let Some(kept) = RUNS.lock().iter_mut().find(|kept| kept.run == run) {
        change(kept);
    }
}

async fn upload(_: &AppHandle, _: &str, _: &str) -> Result<String, String> {
    Err(t("errors.doNoResult"))
}

/// The address of the script's page.

async fn post(_: &AppHandle, _: &mut Value) -> Result<String, String> {
    Err(t("errors.doNoResult"))
}

/// It becomes a part of an address that is opened.
#[allow(dead_code)]
fn is_public_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The button on the card of the run that ended last: sends it. `open`: and
/// shows its page.
#[tauri::command]
pub async fn act_send_result(app: AppHandle, open: bool) -> Result<(), String> {
    let run = ENDED.lock().id;
    let page = send(&app, run).await?;
    match open {
        true => show(&app, &page),
        false => Ok(()),
    }
}

#[allow(deprecated)]
fn show(app: &AppHandle, page: &str) -> Result<(), String> {
    use tauri_plugin_shell::ShellExt;
    app.shell().open(page, None).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(stays_here: Option<StaysHere>) -> Shared {
        let results = json!({"results": [{"durationMs": 1200, "staysHere": stays_here, "steps": [
            {"n": 1, "step": "Sign in as ned@acme.test", "outcome": "passed", "atMs": 800},
            {"n": 2, "step": "Press Apply", "expect": "\"$16.20\" is shown", "outcome": "needs_person", "atMs": 1100, "error": "Only you can do this."},
        ]}]});
        to_share(&results, &["ned@acme.test".into()]).unwrap()
    }

    #[test]
    fn the_page_gets_the_steps_and_no_username() {
        let script = clipy_local_act::script("1. Sign in as ned\n2. Press Apply").unwrap();
        let body = body(&shared(None), &script.mark(), " Checkout ", "r1", "2026-12-28T07:00:00Z");
        assert_eq!(body["scriptId"], script.mark());
        assert_eq!(body["title"], "Checkout");
        assert_eq!(body["steps"][1]["outcome"], "needs-person");
        assert_eq!(body["steps"][1]["atMs"], 1100);
        assert!(!body.to_string().contains("ned@"), "{body}");
        // The page's own test takes the same file.
        let taken = include_str!("qa-run.fixture.json").replace("MARK", &script.mark());
        assert_eq!(body, serde_json::from_str::<Value>(&taken).unwrap());
    }

    #[test]
    fn a_recording_that_tells_something_stays_here() {
        assert_eq!(no_video(&shared(Some(StaysHere::Login)), true), Some(Recording::None("login")));
        assert_eq!(no_video(&shared(Some(StaysHere::Password)), false), Some(Recording::None("password")));
        assert_eq!(no_video(&shared(None), false), Some(Recording::None("off")));
        assert_eq!(no_video(&shared(None), true), None);
    }

    #[test]
    fn the_page_hears_of_a_recording_that_never_comes() {
        let (here, none) = (Recording::Here("a".into()), Recording::None("off"));
        let (waits, knows) = (json!({}), json!({"noVideo": "off"}));
        assert!(is_news(Some(&here), Way::Open, &waits));
        assert!(is_news(Some(&none), Way::Open, &waits));
        assert!(!is_news(Some(&none), Way::Open, &knows));
        assert!(!is_news(None, Way::Open, &waits));
    }

    #[test]
    fn a_recording_that_did_not_arrive_is_tried_again() {
        let here = Recording::Here("a".into());
        assert!(is_news(Some(&here), after(false), &json!({})));
        assert!(!is_news(Some(&here), after(true), &json!({})));
        assert!(!is_news(Some(&here), Way::Going, &json!({})));
    }

    #[test]
    fn only_a_plain_id_becomes_an_address() {
        assert!(is_public_id("aZ3_-x"));
        for id in ["", "a/b", "../x", "a?b", "a b"] {
            assert!(!is_public_id(id), "{id}");
        }
    }
}
