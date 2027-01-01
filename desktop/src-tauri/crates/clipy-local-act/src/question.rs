//! One question to the person's own model and its whole answer, for the parts
//! of the app that need no window and no steps, such as cutting a recording.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::config::PlannerConfig;
use crate::planner::{Message, Planner, Role};

const LONGEST: Duration = Duration::from_secs(180);

/// Whether the command line tool or the provider is there to be asked. Asks
/// nothing.
pub fn can_ask(config: &PlannerConfig) -> bool {
    Planner::new(config, String::new()).is_ok()
}

/// Waits for the answer. `system` holds the rules, `text` the question. The
/// error is for the person. Not for a thread that runs async work.
pub fn ask(config: &PlannerConfig, system: String, text: String, cancel: &AtomicBool) -> Result<String, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "The question could not be sent.".to_string())?;
    runtime.block_on(async {
        let mut planner = Planner::new(config, system).map_err(|e| e.to_string())?;
        let mut reply = planner.ask(vec![Message { role: Role::Person, text, images: Vec::new() }]);
        let whole = async {
            let mut answer = String::new();
            while let Some(piece) = reply.next().await {
                answer += &piece.map_err(|e| e.to_string())?;
            }
            Ok(answer)
        };
        let cancelled = async {
            while !cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::select! {
            answer = whole => answer,
            () = cancelled => Err("Cancelled.".into()),
            () = tokio::time::sleep(LONGEST) => Err("The model did not answer in time.".into()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_the_whole_answer_or_says_why_not() {
        let scripted = PlannerConfig::Scripted(vec!["{\"cut\": []}".into()]);
        let never = AtomicBool::new(false);
        assert!(can_ask(&scripted));
        assert_eq!(ask(&scripted, "Rules".into(), "Question".into(), &never).unwrap(), "{\"cut\": []}");
        let empty = PlannerConfig::Scripted(Vec::new());
        assert!(ask(&empty, String::new(), String::new(), &never).is_err());
        let missing = PlannerConfig::ClaudeCli { path: Some("/nowhere/claude".into()), model: None };
        assert!(!can_ask(&missing));
        assert!(ask(&missing, String::new(), String::new(), &never).unwrap_err().contains("not found"));
    }
}
