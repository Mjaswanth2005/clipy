//! A whole test script, pasted into the box or saved: every step by itself,
//! each with pass or fail (`clipy_local_act::run_script`).

use clipy_local_act::{Script, StepOutcome};

use super::*;

/// For all of it. Each step has a time of its own.
const MAX_DURATION: Duration = Duration::from_secs(60 * 60);
pub(super) const MAX_CHARS: usize = 20_000;
/// The box: as low as a line, and as high as a page of steps.
const HEIGHTS: std::ops::RangeInclusive<f64> = 128.0..=460.0;

/// A step on the card of a script that is over.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScriptLine {
    pub n: u32,
    pub step: String,
    pub outcome: StepOutcome,
    /// Why it did not pass.
    pub note: Option<String>,
    /// An AI was asked for it.
    #[serde(skip)]
    pub ai: bool,
}

/// Which script a run is.
pub(super) struct Which {
    /// Its id, when it is a saved one.
    pub saved: Option<String>,
    /// The same for the same steps (`Script::mark`).
    pub mark: String,
}

/// What the box says about a pasted text before it runs.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Read {
    steps: usize,
    /// How many of them say what has to be so after it.
    checks: usize,
    /// It has more steps than can be run.
    too_long: bool,
    /// A made-up password stands in it, which stays readable where it is saved.
    has_password: bool,
    /// It signs in as somebody that no login is saved for.
    unknown_login: Option<String>,
}

/// Is this a script? Only words are read, here on this computer.
#[tauri::command]
pub async fn act_read_script(app: AppHandle, text: String) -> Option<Read> {
    if text.chars().count() > MAX_CHARS {
        return None;
    }
    let script = clipy_local_act::script(&text)?;
    Some(Read {
        steps: script.steps.len(),
        checks: script.steps.iter().filter(|s| s.expect.is_some()).count(),
        too_long: script.steps.len() > clipy_local_act::MAX_SCRIPT_STEPS,
        has_password: script.has_password(),
        unknown_login: script.unknown_login(&logins::names(&app)),
    })
}

/// The name of the saved script that the box was opened for.
static ASKED: Mutex<Option<String>> = parking_lot::const_mutex(None);

/// What to put in the box when it opens. Its name is enough to run it.
#[tauri::command]
pub async fn act_box_words() -> Option<String> {
    ASKED.lock().take()
}

/// `clipy://do`, from the page of the scripts on Clipy, and
/// `clipy://do?script=<mark>` from the page of one. None: another link.
fn asked_by(url: &tauri::Url) -> Option<Option<String>> {
    if url.scheme() != crate::edition::deep_link_scheme() || url.host_str() != Some("do") {
        return None;
    }
    Some(url.query_pairs().find(|(key, _)| key == "script").map(|(_, mark)| mark.into_owned()))
}

/// Opens the box for such a link, with the script when it is saved on this
/// computer. Nothing of the link's own words gets there, and nothing starts:
/// the person presses Return. False: another kind of link.
pub(crate) fn open_from_link<R: tauri::Runtime>(app: &AppHandle<R>, url: &tauri::Url) -> bool {
    let Some(mark) = asked_by(url) else { return false };
    // The caller is generic over the runtime; the app has one.
    let Some(app) = (app as &dyn std::any::Any).downcast_ref::<AppHandle>().cloned() else {
        return true;
    };
    tauri::async_runtime::spawn(async move {
        let name = mark.as_ref().and_then(|mark| saved::script_called(&app, mark));
        if mark.is_some() && name.is_none() {
            notify(&app, &t("errors.doScriptNotHere"));
        }
        *ASKED.lock() = name;
        guide::not_asked();
        if let Err(message) = open_box(&app).await {
            if needs_setup(&app) {
                let _ = act_open_settings(app.clone()).await;
            }
            notify(&app, &message);
        }
    });
    true
}

/// The box grows with what is pasted.
#[tauri::command]
pub async fn act_box_height(app: AppHandle, height: f64) -> Result<(), String> {
    let window = app.get_webview_window(BOX).ok_or("the Do box is gone")?;
    let height = height.ceil().clamp(*HEIGHTS.start(), *HEIGHTS.end());
    window
        .set_size(tauri::LogicalSize::new(BOX_SIZE.0, height))
        .map_err(|e| e.to_string())
}

/// A name for the person: its title, or how it begins.
pub(super) fn title(script: &Script) -> String {
    let title = match script.title.is_empty() {
        true => script.steps.first().map(|s| s.label()).unwrap_or_default(),
        false => script.title.clone(),
    };
    script.without_passwords(&title)
}

/// `saved`: the saved one that it is, and its name. That one runs without an
/// AI too, as far as it can.
pub(super) async fn begin(
    app: &AppHandle,
    script: Script,
    saved: Option<(String, String)>,
    said_at: Option<Instant>,
    target: Option<PasteTarget>,
) -> Result<(), String> {
    if script.steps.len() > clipy_local_act::MAX_SCRIPT_STEPS {
        return Err(t("errors.doScriptLong"));
    }
    let ready = match check(app) {
        Ok(ready) => Some(ready),
        Err(message) if saved.is_none() => return Err(message),
        Err(_) => None,
    };
    let (mut config, sent_to) = match ready {
        Some(ready) => {
            let config = run_config(&ready, target);
            let sent_to = SentTo {
                taught: config.taught.clone(),
                tutorial: false,
                backup_chosen: ready.stored.backup.is_some(),
                first: ready.destination,
                backup: ready.backup.map(|(_, to)| to),
                went_on: None,
            };
            (config, Some(sent_to))
        }
        None => {
            let none = clipy_local_act::PlannerConfig::Scripted(Vec::new());
            (base_config(&check_here(app)?, none, target), None)
        }
    };
    if !config.mode.acts() {
        return Err(t("errors.doScriptMode"));
    }
    config.limits.max_duration = MAX_DURATION;
    config.logins = logins::for_scripts(app);
    config.said_at = said_at;
    config.saved_script = saved.is_some();
    let (saved, name) = saved.unzip();
    let name = name.map_or_else(|| title(&script), |name| script.without_passwords(&name));
    let which = Which { saved, mark: script.mark() };
    launch(app, name, config.mode, sent_to, None, Some(which), move || {
        Ok(clipy_local_act::run_script(script, config))
    })
    .await
    .map(drop)
}

/// What the library says about it: how many passed, and what did not.
pub(super) fn summary(lines: &[ScriptLine], summary: String) -> String {
    let wrong = lines
        .iter()
        .filter(|l| l.outcome != StepOutcome::Passed)
        .map(|l| {
            let how = match l.outcome {
                StepOutcome::NeedsPerson => "needs a person",
                StepOutcome::NotRun => "not run",
                _ => "failed",
            };
            let why = l.note.as_ref().map_or(String::new(), |n| format!(" {n}"));
            format!("\n{}. {}: {how}.{why}", l.n, l.step)
        });
    std::iter::once(summary).chain(wrong).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_says_what_did_not_pass() {
        let line = |n, outcome, note: Option<&str>| ScriptLine {
            n,
            step: format!("Step {n}"),
            outcome,
            note: note.map(str::to_string),
            ai: false,
        };
        let lines = [
            line(1, StepOutcome::Passed, None),
            line(2, StepOutcome::Failed, Some("\"Saved\" is not there.")),
            line(3, StepOutcome::NotRun, None),
        ];
        assert_eq!(
            summary(&lines, "1 of 3 steps passed.".into()),
            "1 of 3 steps passed.\n2. Step 2: failed. \"Saved\" is not there.\n3. Step 3: not run."
        );
    }

    #[test]
    fn a_link_names_a_script_and_brings_no_words() {
        let asked = |link: &str| asked_by(&tauri::Url::parse(&link.replace("clipy", crate::edition::deep_link_scheme())).unwrap());
        assert_eq!(asked("clipy://do"), Some(None));
        assert_eq!(asked("clipy://do?script=3f2a"), Some(Some("3f2a".into())));
        assert_eq!(asked("clipy://do?task=delete%20it"), Some(None));
        assert_eq!(asked("clipy://guide?link=x"), None);
        assert_eq!(asked("https://do/?script=3f2a"), None);
    }

    #[test]
    fn a_script_without_a_title_is_called_by_its_first_step() {
        let named = clipy_local_act::script("Checkout\n1. Open the shop\n2. Press Buy").unwrap();
        assert_eq!(title(&named), "Checkout");
        let bare = clipy_local_act::script("1. Open the shop\n2. Press Buy").unwrap();
        assert_eq!(title(&bare), "Open the shop");
        let tells = "Password: hunter2x\n1. Type \"hunter2x\" into Notes\n2. Press Save";
        let tells = title(&clipy_local_act::script(tells).unwrap());
        assert!(!tells.contains("hunter2x"), "{tells}");
    }
}
