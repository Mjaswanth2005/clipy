//! What a script's result may say outside this computer: the page on Clipy
//! that a person can send it to. Saved logins stay here, their usernames
//! included, and so does every password.

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::event::StepOutcome;
use crate::look::HIDDEN;

/// More than a step can have. What a window says instead can be longer.
const MAX_TEXT: usize = 1_500;

/// Why a run's video stays on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StaysHere {
    /// It used a saved login, or the username of one was to be seen.
    Login,
    /// A password was to be read.
    Password,
}

/// A run of a script, without what must not leave this computer.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shared {
    pub steps: Vec<SharedStep>,
    pub duration_ms: u64,
    #[serde(skip)]
    pub stays_here: Option<StaysHere>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedStep {
    pub n: u32,
    pub step: String,
    pub expect: Option<String>,
    pub outcome: &'static str,
    /// On the video's clock.
    pub at_ms: Option<u64>,
    pub error: Option<String>,
}

/// Reads a run's `results.json`. `usernames`: of the saved logins.
pub fn to_share(results: &Value, usernames: &[String]) -> Option<Shared> {
    let result = results["results"].as_array()?.first()?;
    let names = Names::new(usernames);
    let steps = result["steps"].as_array()?.iter().map(|step| {
        let text = |key: &str| {
            let text = names.hide(step[key].as_str()?);
            Some(text.chars().take(MAX_TEXT).collect::<String>())
        };
        let outcome: StepOutcome = serde_json::from_value(step["outcome"].clone()).ok()?;
        Some(SharedStep {
            n: u32::try_from(step["n"].as_u64()?).ok()?,
            step: text("step")?,
            expect: text("expect"),
            outcome: match outcome {
                StepOutcome::Passed => "passed",
                StepOutcome::Failed => "failed",
                StepOutcome::NeedsPerson => "needs-person",
                StepOutcome::NotRun => "not-run",
            },
            at_ms: step["atMs"].as_u64(),
            error: text("error"),
        })
    });
    Some(Shared {
        steps: steps.collect::<Option<Vec<_>>>()?,
        duration_ms: result["durationMs"].as_u64().unwrap_or_default(),
        stays_here: serde_json::from_value(result["staysHere"].clone()).ok(),
    })
}

/// Usernames, to find in a text and to take out of it: in any case, and only
/// as a word of their own.
#[derive(Default)]
pub struct Names(Vec<Regex>);

impl Names {
    pub fn new(names: &[String]) -> Names {
        let mut names: Vec<&str> = names.iter().map(|n| n.trim()).collect();
        // One can be a part of another.
        names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        names.dedup();
        let all = names.into_iter().filter(|n| !n.is_empty()).filter_map(|n| {
            RegexBuilder::new(&regex::escape(n))
                .case_insensitive(true)
                .build()
                .ok()
        });
        Names(all.collect())
    }

    /// Of these, the ones that say who somebody is. "admin" stands on many
    /// pages where nobody is signed in. Any other name counts, also one that
    /// is a plain word: the video then stays here once too often.
    pub(crate) fn telling(names: &[String]) -> Names {
        const ROLES: &[&str] = &[
            "admin", "administrator", "customer", "demo", "editor", "guest", "manager", "member",
            "owner", "root", "staff", "support", "test", "tester", "user", "username", "viewer",
        ];
        let role = |n: &&String| ROLES.contains(&n.trim().to_lowercase().as_str());
        let own = names.iter().filter(|n| !role(n)).cloned();
        Names::new(&own.collect::<Vec<_>>())
    }

    fn places(name: &Regex, text: &str) -> Vec<(usize, usize)> {
        let free = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
        name.find_iter(text)
            .map(|m| (m.start(), m.end()))
            .filter(|&(from, to)| {
                free(text[..from].chars().next_back()) && free(text[to..].chars().next())
            })
            .collect()
    }

    pub(crate) fn stand_in(&self, text: &str) -> bool {
        self.0
            .iter()
            .any(|name| !Names::places(name, text).is_empty())
    }

    pub fn hide(&self, text: &str) -> String {
        let mut text = text.to_string();
        for name in &self.0 {
            for (from, to) in Names::places(name, &text).into_iter().rev() {
                text.replace_range(from..to, HIDDEN);
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_saved_username_is_in_none_of_its_texts() {
        let results = json!({"results": [{
            "title": "Sign-in", "outcome": "failed", "durationMs": 900, "staysHere": "login",
            "steps": [
                {"n": 1, "step": "Sign in as Ned@Acme.test", "expect": "\"Hello ned@acme.test\" is shown",
                 "outcome": "failed", "ms": 5, "atMs": 700, "error": "\"Hello ned@acme.test\" is not there."},
                {"n": 2, "step": "Open benned", "outcome": "not_run", "ms": 0},
            ],
        }]});
        let shared = to_share(&results, &names(&["ned", "ned@acme.test", " "])).unwrap();
        assert_eq!(shared.stays_here, Some(StaysHere::Login));
        assert_eq!(shared.duration_ms, 900);
        let first = &shared.steps[0];
        assert_eq!(first.step, format!("Sign in as {HIDDEN}"));
        assert_eq!(first.expect, Some(format!("\"Hello {HIDDEN}\" is shown")));
        assert_eq!(
            first.error,
            Some(format!("\"Hello {HIDDEN}\" is not there."))
        );
        assert_eq!((first.outcome, first.at_ms), ("failed", Some(700)));
        // Only as a word of its own.
        assert_eq!(shared.steps[1].step, "Open benned");
        assert_eq!(shared.steps[1].outcome, "not-run");
    }

    #[test]
    fn what_is_no_result_is_not_shared() {
        for results in [
            json!({}),
            json!({"results": []}),
            json!({"results": [{"steps": [{"n": 1, "step": "Open it", "outcome": "well"}]}]}),
        ] {
            assert_eq!(to_share(&results, &[]), None, "{results}");
        }
    }

    #[test]
    fn only_the_name_of_a_role_tells_nothing() {
        let telling = Names::telling(&names(&[" Admin", "ned@acme.test", "ada_1", "johndoe", "Jo Doe"]));
        assert!(!telling.stand_in("Admin settings"));
        assert!(telling.stand_in("Welcome back, JohnDoe!"));
        assert!(telling.stand_in("jo doe"));
        assert!(telling.stand_in("Signed in as NED@acme.test"));
        assert!(telling.stand_in("ada_1"));
        assert!(!telling.stand_in("nada_12"));
    }
}
