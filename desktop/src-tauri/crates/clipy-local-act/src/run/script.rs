//! Runs a whole test script: one step after the other, by itself, and says for
//! each whether it passed.
//!
//! A step is done like a task of its own: at once where its words name what to
//! press, as it was done the last time in a script that was saved, or by the
//! model. What it expects is looked for in the window. Words in quotes need no
//! model for that; for the rest it is asked to look and may do nothing else.
//! What it says counts only with words that do stand in the window.
//!
//! A step that fails does not end the script. Every action goes through
//! [`Run::act`], with the same gate and the same stop as any other.

use serde::Serialize;

use super::repeat::Was;
use super::*;
use crate::config::PlannerConfig;
use crate::event::StepOutcome;
use crate::script::{self, Script, ScriptStep, Words};
use crate::share::{Names, StaysHere};

/// What one step may take. A script as a whole has `Limits::max_duration`.
const STEP_TIME: Duration = Duration::from_secs(4 * 60);
pub(super) const STEP_TURNS: u32 = 25;
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// Longer than this and the model is the faster one.
const FIELD_COMES_UP: Duration = Duration::from_millis(1500);
/// Steps in a row that could not be done. The next ones then begin from
/// somewhere else than they were written for.
const LOST_AFTER: u32 = 2;

/// One step's result, in the words of `clipy qa`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Passed {
    n: u32,
    step: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expect: Option<String>,
    outcome: StepOutcome,
    ms: u64,
    /// When it was done, on the video's clock.
    #[serde(skip_serializing_if = "Option::is_none")]
    at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// A model was asked for it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    ai: bool,
}

/// How a step came out.
pub(super) struct Came {
    outcome: StepOutcome,
    why: Option<String>,
    /// It could not be done, which is worse for the next one than something
    /// that is not as expected.
    lost: bool,
}

impl Came {
    pub(super) fn passed() -> Came {
        Came {
            outcome: StepOutcome::Passed,
            why: None,
            lost: false,
        }
    }

    pub(super) fn failed(why: impl Into<String>, lost: bool) -> Came {
        Came {
            outcome: StepOutcome::Failed,
            why: Some(why.into()),
            lost,
        }
    }

    pub(super) fn needs_person(why: impl Into<String>) -> Came {
        Came {
            outcome: StepOutcome::NeedsPerson,
            why: Some(why.into()),
            lost: true,
        }
    }
}

/// How long something is waited for. A pause does not count.
pub(super) struct Active {
    since: Instant,
    deadline: Instant,
}

impl Active {
    pub(super) fn now(run: &Run) -> Active {
        Active {
            since: Instant::now(),
            deadline: run.deadline,
        }
    }

    pub(super) fn elapsed(&self, run: &Run) -> Duration {
        // A pause moves the deadline by as much as it took.
        let held = run.deadline.saturating_duration_since(self.deadline);
        self.since.elapsed().saturating_sub(held)
    }
}

impl Run {
    pub(super) async fn script(&mut self, mut script: Script) -> Result<Infallible, End> {
        // It has all its words.
        self.control.close(false);
        if !self.config.mode.acts() {
            let why = "A script runs in Background or Drive.";
            return Err(End::Failed(why.into()));
        }
        self.tests = script.test_sites();
        self.made_up = script.secrets();
        let logins = self.config.logins.as_ref().map(|l| l.0.logins());
        let names: Vec<String> = logins.into_iter().flatten().map(|l| l.username).collect();
        self.desk.names = Names::telling(&names);
        self.roll().await;
        let began = Instant::now();
        let mut over = self.deadline;
        let of = script.steps.len() as u32;
        let text = script.text();
        let mut results: Vec<Passed> = Vec::new();
        let mut was: Option<Was> = None;
        let mut lost = 0;
        let mut broke = None;
        for i in 0..script.steps.len() {
            let (n, step) = (i as u32 + 1, script.steps[i].clone());
            let skip = if broke.is_some() {
                Some("The script ended before it.")
            } else if Instant::now() >= over {
                Some("The script took too long.")
            } else if lost >= LOST_AFTER && !script::begins_anew(&step.step) {
                Some("The steps before it could not be done.")
            } else {
                None
            };
            let start = Instant::now();
            let (turns, read) = (self.turns, self.orders.is_some());
            let came = match skip {
                Some(why) => Came {
                    outcome: StepOutcome::NotRun,
                    why: Some(why.into()),
                    lost: false,
                },
                None => {
                    self.tell(n, of, &step, None, None, false);
                    let until = over.min(start + STEP_TIME);
                    self.deadline = until;
                    let came = self
                        .script_step(n, of, &text, &mut script.steps[i], &mut was)
                        .await;
                    // What a pause gave the step, the script gets too.
                    over += self.deadline.saturating_duration_since(until);
                    match came {
                        Ok(came) => came,
                        // A stop is one at once, and what there is stays.
                        Err(end) => {
                            let why = match &end {
                                End::Failed(why) => why.clone(),
                                _ => "Stopped.".into(),
                            };
                            broke = Some(end);
                            Came::failed(why, true)
                        }
                    }
                }
            };
            let why = came.why.as_deref().map(|why| self.public(why));
            match came.outcome {
                StepOutcome::NotRun => {}
                _ if came.lost => lost += 1,
                _ => lost = 0,
            }
            // Reading the script for what it orders asks a model too.
            let ai = self.turns > turns || (!read && self.orders.is_some());
            self.tell(n, of, &step, Some(came.outcome), why.clone(), ai);
            results.push(Passed {
                n,
                step: self.public(&step.label()),
                expect: self.expected(&step),
                outcome: came.outcome,
                ms: ms(start.elapsed()),
                at_ms: (came.outcome != StepOutcome::NotRun).then(|| self.folder.elapsed_ms()),
                error: why,
                ai,
            });
            self.keep(&script, &results, began);
        }
        self.deadline = over;
        self.scripted = Some(script);
        if let Some(end) = broke {
            return Err(end);
        }
        let passed = results
            .iter()
            .filter(|r| r.outcome == StepOutcome::Passed)
            .count();
        let summary = match passed == results.len() {
            true if of == 1 => "The step passed.".to_string(),
            true => format!("All {of} steps passed."),
            false => format!("{passed} of {of} steps passed."),
        };
        let outcome = match passed == results.len() {
            true => Outcome::Done,
            false => Outcome::SomeFailed,
        };
        Err(End::Finished(outcome, summary))
    }

    fn tell(
        &self,
        n: u32,
        of: u32,
        step: &ScriptStep,
        outcome: Option<StepOutcome>,
        note: Option<String>,
        ai: bool,
    ) {
        self.emit(ActEvent::ScriptStep {
            n,
            of,
            step: self.public(&step.label()),
            expect: self.expected(step),
            outcome,
            note,
            ai,
        });
    }

    /// What others may read of it: events, results, the model.
    fn public(&self, text: &str) -> String {
        script::hide(&script::masked(text), &self.made_up)
    }

    fn expected(&self, step: &ScriptStep) -> Option<String> {
        let own = step.expect.as_deref().filter(|_| !step.step.is_empty());
        own.map(|expect| self.public(expect))
    }

    /// Whether the video may be sent anywhere, should the person ask for it.
    fn stays_here(&self) -> Option<StaysHere> {
        if self.sign_ins.saved || self.desk.named {
            return Some(StaysHere::Login);
        }
        (self.typed_openly || self.desk.showed).then_some(StaysHere::Password)
    }

    /// The results so far, as `clipy qa run --json` prints them.
    fn keep(&self, script: &Script, results: &[Passed], began: Instant) {
        let first = |outcome| results.iter().find(|r| r.outcome == outcome);
        let wrong = first(StepOutcome::NeedsPerson).or(first(StepOutcome::Failed));
        // Steps that were not run, or not yet, make it no test that passed.
        let missing = first(StepOutcome::NotRun);
        let whole = missing.is_none() && results.len() == script.steps.len();
        let outcome = match wrong {
            Some(r) => r.outcome,
            None if whole => StepOutcome::Passed,
            None => StepOutcome::Failed,
        };
        let error = match wrong.or(missing) {
            Some(r) => r.error.clone(),
            None if whole => None,
            None => Some("The run ended early.".into()),
        };
        let title = match script.title.is_empty() {
            true => "Script".to_string(),
            false => self.public(&script.title),
        };
        let name: String = title
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let file = serde_json::json!({"results": [{
            "name": name,
            "title": title,
            "outcome": outcome,
            "steps": results,
            "durationMs": ms(began.elapsed()),
            "staysHere": self.stays_here(),
            "error": error,
        }]});
        self.folder.results(&file);
    }

    /// Err: the run cannot go on.
    async fn script_step(
        &mut self,
        n: u32,
        of: u32,
        script: &str,
        step: &mut ScriptStep,
        was: &mut Option<Was>,
    ) -> Result<Came, End> {
        self.actions = 0;
        self.refused = 0;
        self.said_no.clear();
        self.notes.clear();
        self.taken = Taken::default();
        let mut again = false;
        // The login is all that a sign-in needs, so no model is asked and no
        // recipe is kept.
        let signs_in = script::sign_in(&step.step);
        let came = match &signs_in {
            Some(sign_in) => self.sign_in(script, step, sign_in).await?,
            None if self.sign_ins.worked == Some(false) && script::signs_out(&step.step) => {
                self.sign_ins.worked = None;
                Some(Came {
                    why: Some("Nobody was signed in.".into()),
                    ..Came::passed()
                })
            }
            None => None,
        };
        if let Some(came) = came {
            if came.outcome != StepOutcome::Passed {
                return Ok(came);
            }
            return Ok(match step.expect.clone() {
                Some(expect) if signs_in.is_some() => self.is_so(n, of, &expect).await?,
                _ => came,
            });
        }
        if !step.step.is_empty() {
            let known = step.recipe.clone();
            let done = match known {
                Some(recipe) => self.as_before(recipe, was).await?,
                None => Some(Err("It was not done before.".to_string())),
            };
            again = matches!(done, Some(Ok(())));
            let came = match done {
                Some(Ok(())) => Came::passed(),
                None => Came::needs_person(self.what_stopped_it()),
                // Its words can be enough without a model too, unless a part
                // of it is done already.
                Some(Err(why)) if step.recipe.is_some() && !self.has_model() => {
                    let begun = step.recipe.as_ref().is_some_and(|r| r.len() > 1);
                    let came = match begun {
                        true => Came::failed(String::new(), true),
                        false => self.do_step(n, of, script, step).await?,
                    };
                    match came.outcome {
                        StepOutcome::Failed => Came::failed(why, true),
                        _ => came,
                    }
                }
                Some(Err(why)) => {
                    if step.recipe.is_some() {
                        self.notes.push(format!("This step was begun as it was done the last time, and that did not fit any more: {why} A part of it can be done already."));
                    }
                    self.do_step(n, of, script, step).await?
                }
            };
            if came.outcome != StepOutcome::Passed {
                return Ok(came);
            }
        }
        let recipe = self.taken.recipe();
        let came = match step.expect.clone() {
            Some(expect) => self.is_so(n, of, &expect).await?,
            None => Came::passed(),
        };
        // Only what passed is worth doing in the same way again.
        if came.outcome == StepOutcome::Passed && !again {
            step.recipe = recipe;
        }
        Ok(came)
    }

    fn has_model(&self) -> bool {
        !self.model_gone
            && !matches!(&self.config.planner, PlannerConfig::Scripted(lines) if lines.is_empty())
    }

    /// The step the way it was done before. None: only the person can do it
    /// or allow it.
    async fn as_before(
        &mut self,
        recipe: Vec<SavedStep>,
        was: &mut Option<Was>,
    ) -> Result<Option<Result<(), String>>, End> {
        for one in &recipe {
            match self.again(one, was).await {
                Ok(Ok(())) => {}
                Ok(Err(why)) => return Ok(Some(Err(format!("{}. {why}", one.label())))),
                Err(End::Finished(Outcome::Stopped | Outcome::Question, _)) => return Ok(None),
                Err(End::Finished(_, why)) => return Ok(Some(Err(why))),
                Err(end) => return Err(end),
            }
        }
        Ok(Some(Ok(())))
    }

    pub(super) fn what_stopped_it(&self) -> String {
        match (self.refused > 0, self.said_no.last()) {
            (false, Some(_)) => "It needs your yes.".into(),
            _ => "Only you can do this.".into(),
        }
    }

    async fn do_step(
        &mut self,
        n: u32,
        of: u32,
        script: &str,
        step: &ScriptStep,
    ) -> Result<Came, End> {
        self.task = self.public(&step.step);
        self.meant = teach::meant(&self.task, &self.config.taught);
        if let Some(came) = self.fill_in(script, &step.step).await? {
            return Ok(came);
        }
        let next = match &step.expect {
            Some(expect) => format!(
                " After it, this will be looked for: {}",
                quote(&self.public(expect))
            ),
            None => String::new(),
        };
        self.notes.push(format!(
            "The steps before it are over. Now do step {n} of {of}, and only this: {} Answer done when it is done.{next}",
            quote(&self.task)
        ));
        let Err(end) = self.part(true).await;
        self.came(end)
    }

    /// What an end of `part` says about a step.
    fn came(&self, end: End) -> Result<Came, End> {
        let person = self.refused > 0 || !self.said_no.is_empty();
        Ok(match end {
            End::Finished(Outcome::Done, _) => Came::passed(),
            End::Finished(..) | End::Judged(Err(_)) | End::Cannot(_) if person => {
                Came::needs_person(self.what_stopped_it())
            }
            End::Finished(_, why) | End::Cannot(why) => Came::failed(why, true),
            End::Judged(Ok(_)) => Came::passed(),
            End::Judged(Err(why)) => Came::failed(why, true),
            // Without the driver nothing goes on. A model that gave no answer
            // fails its own step, and the others may not need one.
            End::Failed(why) if why != DRIVER_STOPPED => Came::failed(why, true),
            end => return Err(end),
        })
    }

    /// "Type "ada" into Username", when one field has that name.
    async fn fill_in(&mut self, script: &str, words: &str) -> Result<Option<Came>, End> {
        let Some((field, text)) = script::fill(words).filter(|(_, text)| !text.is_empty()) else {
            return Ok(None);
        };
        // The page can still be coming up. Without a model there is nobody
        // else to find it.
        let since = Active::now(self);
        let most = match self.has_model() {
            true => FIELD_COMES_UP,
            false => self.config.limits.find_timeout,
        };
        let (look, element) = loop {
            let look = self.look_to_plan().await?;
            if let Some(element) = look.field(&field) {
                break (look, element);
            }
            if since.elapsed(self) >= most {
                return Ok(None);
            }
            tokio::time::sleep(LOOK_AGAIN).await;
            alive(self.desk.follow().await)?;
        };
        if look.find(element).is_some_and(|e| look.is_password(e)) {
            if !script::names_a_password(&field) {
                let why = "It hides what is typed. Call it \"Password\" in the script, so that Clipy keeps that text out of the results.";
                return Ok(Some(Came::needs_person(why)));
            }
            let typed = self.made_up_password(script, element, &text, &look).await?;
            return Ok(Some(
                typed.unwrap_or_else(|| Came::needs_person("Only you can do this.")),
            ));
        }
        let command = Command::Type {
            element: Some(element),
            text: text.clone(),
        };
        let landed = self.landed;
        self.act(&command, &look).await?;
        if self.refused > 0 || !self.said_no.is_empty() {
            return Ok(Some(Came::needs_person(self.what_stopped_it())));
        }
        let shown = !self.notes.iter().any(|n| n.contains(NOT_SHOWN));
        Ok((self.landed > landed && shown).then(Came::passed))
    }

    /// Is it as the step expects?
    async fn is_so(&mut self, n: u32, of: u32, expect: &str) -> Result<Came, End> {
        if let Some(words) = script::words(expect) {
            return Ok(match self.wait_for(&words).await? {
                None => Came::passed(),
                Some(why) => Came::failed(why, false),
            });
        }
        // What showed it the last time proves nothing now: the words can stand
        // there and the rest be wrong.
        if !self.has_model() {
            return Ok(Came::failed("Checking this needs your AI.", false));
        }
        self.judging = true;
        self.notes.push(format!(
            "Step {n} of {of} is done. Now only look, and do nothing: is this so? {} Answer pass or fail.",
            quote(&self.public(expect))
        ));
        let result = self.part(false).await;
        self.judging = false;
        let Err(end) = result;
        match end {
            End::Judged(Ok(_)) => Ok(Came::passed()),
            End::Judged(Err(why)) => Ok(Came::failed(why, false)),
            End::Finished(..) => Ok(Came::failed("It could not tell.", false)),
            end => self.came(end),
        }
    }

    /// Looks until the words are there, or gone. What is wrong when the time
    /// is over.
    async fn wait_for(&mut self, words: &Words) -> Result<Option<String>, End> {
        let since = Active::now(self);
        loop {
            self.hold().await?;
            alive(self.desk.follow().await)?;
            let look = alive(self.desk.look(false).await)?.unwrap_or_else(Look::nothing);
            let missing = words
                .shown
                .iter()
                .find(|text| !look.shows_on(text, words.on));
            let still = words.gone.iter().find(|text| look.shows_on(text, words.on));
            let wrong = match (missing, still) {
                (Some(text), _) => Some(format!("{} is not there.", quote(text))),
                (_, Some(text)) => Some(format!("{} is still there.", quote(text))),
                // Of a list that ends early nobody knows what is missing.
                _ if !words.gone.is_empty() && (look.cut || look.window.id == 0) => {
                    Some("The window could not be read to its end.".to_string())
                }
                _ => None,
            };
            // What comes up after the step's time is over counts no more.
            if Instant::now() >= self.deadline {
                return Ok(Some("It took too long.".into()));
            }
            if wrong.is_none() || since.elapsed(self) >= self.config.limits.find_timeout {
                return Ok(wrong);
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        }
    }

    /// `pass` and `fail` in an answer.
    pub(super) fn judge_answer(
        &mut self,
        command: &Command,
        look: &Look,
        acted: bool,
    ) -> Result<Flow, End> {
        let wrong = match command {
            _ if !self.in_script => "only in a test script.",
            _ if acted => "look what your commands did first.",
            Command::Fail { why } => return Err(End::Judged(Err(one_line(why, 500)))),
            Command::Pass { .. } if !self.judging => {
                return Err(End::Finished(Outcome::Done, "Done.".into()))
            }
            Command::Pass { words } if !words.trim().is_empty() && look.shows(words) => {
                return Err(End::Judged(Ok(())))
            }
            _ => "those words do not stand in the window. Copy the ones that show it exactly, or answer fail.",
        };
        self.notes.push(format!("{}: {wrong}", command.verb()));
        Ok(Flow::LookAgain)
    }
}
