//! Whole test scripts: every step by itself, each with its own result, and
//! again without a model once they are saved.
#![cfg(unix)]

mod common;

use std::time::Duration;

use clipy_local_act::{
    run_script, script, ActConfig, ActEvent, Draft, Mode, Outcome, PlannerConfig, SavedTasks,
    StepOutcome,
};
use common::{collect, control, window, Screen};
use serde_json::{json, Value};

#[test]
fn fake_driver_main() {
    common::fake_driver_main();
}

fn screen(title: &str, rows: Value, black: u32) -> Value {
    json!({"windows": [window(5, "Shop", title, rows, black)], "cursor": {"x": 1, "y": 1}})
}

fn text(words: &str, i: u32) -> Value {
    control("label", words, i)
}

fn then(mut state: Value, tool: &str, next: Value) -> Value {
    state["then"][tool] = next;
    state
}

/// Sign in, then a shop whose cart button leads to an error.
fn shop() -> Value {
    let sign_in = json!([
        control("text box", "Username", 0),
        control("push button", "Log in", 1),
    ]);
    let home = json!([
        text("Welcome, Ada", 0),
        text("Blue mug $18", 1),
        control("push button", "Add to cart", 2),
        control("link", "Orders", 3),
    ]);
    let error = json!([
        text("Out of stock", 0),
        control("push button", "Add to cart", 1),
        control("link", "Orders", 2),
    ]);
    let orders = json!([text("No orders yet", 0)]);
    let orders = screen("Orders", orders, 40);
    let error = then(screen("Error", error, 60), "click", orders);
    let home = then(screen("Home", home, 30), "click", error);
    then(screen("Sign in", sign_in, 0), "click", home)
}

const SHOP: &str = "Shop test
1. Type \"ada\" into Username
2. Press Log in. Expected: \"Welcome, Ada\" is shown
3. Verify that the mug costs 18 dollars
4. Press Add to cart. Expected: \"In your cart\" is shown
5. Press Orders. Expected: \"No orders yet\" is shown
6. Press Refund
7. Verify that \"Error\" is not shown";

fn fast(mut config: ActConfig) -> ActConfig {
    config.limits.find_timeout = Duration::from_millis(700);
    config.auto = true;
    config.full_auto = true;
    config
}

async fn run(screen: &Screen, words: &str, replies: &[&str]) -> Vec<ActEvent> {
    let config = fast(screen.script(Mode::Background, replies));
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    collect(&handle, &mut events, Some(false)).await
}

/// "2 passed", "4 failed: why", with "ai" where a model was asked.
fn results(events: &[ActEvent]) -> Vec<String> {
    let line = |e: &ActEvent| match e {
        ActEvent::ScriptStep {
            n,
            outcome: Some(outcome),
            note,
            ai,
            ..
        } => {
            let how = match outcome {
                StepOutcome::Passed => "passed",
                StepOutcome::Failed => "failed",
                StepOutcome::NeedsPerson => "needs a person",
                StepOutcome::NotRun => "not run",
            };
            let ai = if *ai { " ai" } else { "" };
            let note = note.as_ref().map_or(String::new(), |n| format!(": {n}"));
            Some(format!("{n} {how}{ai}{note}"))
        }
        _ => None,
    };
    events.iter().filter_map(line).collect()
}

fn ended(events: &[ActEvent]) -> (Outcome, String) {
    match events.last() {
        Some(ActEvent::Finished {
            outcome, summary, ..
        }) => (*outcome, summary.clone()),
        other => panic!("{other:#?}"),
    }
}

fn draft(events: &[ActEvent]) -> Draft {
    let found = events.iter().find_map(|e| match e {
        ActEvent::Repeatable { draft, .. } => draft.clone(),
        _ => None,
    });
    found.expect("a script can be saved")
}

#[tokio::test]
async fn every_step_runs_and_says_how_it_went() {
    let screen = Screen::new(shop());
    let replies = [
        "pass \"$18\"",
        "fail \"There is no Refund button.\"",
        "done \"no\"",
    ];
    let seen = run(&screen, SHOP, &replies).await;
    assert_eq!(
        results(&seen),
        [
            "1 passed",
            "2 passed",
            "3 passed ai",
            "4 failed: \"In your cart\" is not there.",
            "5 passed",
            "6 failed ai: There is no Refund button.",
            "7 passed",
        ]
    );
    assert_eq!(
        ended(&seen),
        (Outcome::SomeFailed, "5 of 7 steps passed.".into())
    );
    let tools: Vec<String> = screen.acts().into_iter().map(|(tool, _)| tool).collect();
    assert_eq!(tools, ["type_text", "click", "click", "click"]);

    // The results are kept beside the video, as `clipy qa` writes them.
    let Some(ActEvent::Finished { run_dir, .. }) = seen.last() else {
        panic!()
    };
    let file = std::fs::read(run_dir.join("results.json")).unwrap();
    let file: Value = serde_json::from_slice(&file).unwrap();
    let result = &file["results"][0];
    assert_eq!(result["name"], "shop-test");
    assert_eq!(result["outcome"], "failed");
    assert_eq!(result["error"], "\"In your cart\" is not there.");
    let steps = result["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 7);
    assert_eq!(steps[1]["outcome"], "passed");
    assert_eq!(steps[1]["expect"], "\"Welcome, Ada\" is shown");
    // A step that only looks says so.
    assert_eq!(steps[2]["step"], "Check: the mug costs 18 dollars");
    assert!(steps[2]["expect"].is_null());
    assert!(steps[1]["atMs"].is_number() && steps[1]["ms"].is_number());
}

#[tokio::test]
async fn a_saved_script_runs_again_and_only_judging_needs_a_model() {
    let screen = Screen::new(shop());
    let words = SHOP.replace("6. Press Refund\n7.", "6.");
    let seen = run(&screen, &words, &["pass \"$18\""]).await;
    assert_eq!(ended(&seen).1, "5 of 6 steps passed.");

    let tasks = SavedTasks::new(screen.dir.path().join("tasks"));
    let task = tasks.save(&draft(&seen), "Shop", vec![]).unwrap();
    let task = tasks.get(&task.id).unwrap();
    assert_eq!((task.step_count(), task.asks().len()), (6, 0));

    screen.show(shop());
    // "$18" stood there the last time, which proves nothing now.
    let config = fast(screen.script(Mode::Background, &["fail \"It costs 20.\""]));
    let script = task.script().unwrap().clone();
    let (handle, mut events) = run_script(script, config);
    let again = collect(&handle, &mut events, None).await;
    assert_eq!(
        results(&again),
        [
            "1 passed",
            "2 passed",
            "3 failed ai: It costs 20.",
            // Adding was never seen to do what it should, so there is no way to
            // do it that is known to work, but its words are enough.
            "4 failed: \"In your cart\" is not there.",
            "5 passed",
            "6 passed",
        ]
    );
    let asked = again.iter().filter(|e| matches!(e, ActEvent::Thinking));
    assert_eq!(asked.count(), 1);
}

/// A link that became a button is still what the step says.
#[tokio::test]
async fn without_a_model_the_words_of_a_step_are_tried_too() {
    let screen = Screen::new(shop());
    let words = "1. Press Log in. Expected: \"Welcome, Ada\" is shown\n2. Press Orders. Expected: \"Out of stock\" is shown";
    let seen = run(&screen, words, &[]).await;
    assert_eq!(ended(&seen).1, "All 2 steps passed.");
    let tasks = SavedTasks::new(screen.dir.path().join("tasks"));
    let task = tasks.save(&draft(&seen), "Orders", vec![]).unwrap();
    let mut other = shop();
    let home = &mut other["then"]["click"]["windows"][0]["content"]["elements"];
    home[3]["role"] = json!("push button");
    screen.show(other);
    let config = fast(screen.script(Mode::Background, &[]));
    let (handle, mut events) = run_script(task.script().unwrap().clone(), config);
    let again = collect(&handle, &mut events, None).await;
    assert_eq!(results(&again), ["1 passed", "2 passed"]);
}

#[tokio::test]
async fn what_moved_is_found_again_by_the_model_and_learned() {
    let screen = Screen::new(shop());
    let words =
        "1. Type \"ada\" into Username\n2. Press Log in. Expected: \"Welcome, Ada\" is shown";
    let seen = run(&screen, words, &[]).await;
    assert_eq!(ended(&seen), (Outcome::Done, "All 2 steps passed.".into()));
    let tasks = SavedTasks::new(screen.dir.path().join("tasks"));
    let task = tasks.save(&draft(&seen), "Sign in", vec![]).unwrap();

    let mut moved = shop();
    moved["windows"][0]["content"]["elements"][1]["label"] = json!("Continue");
    screen.show(moved.clone());
    let config = fast(screen.script(Mode::Background, &["press #2", "done"]));
    let (handle, mut events) = run_script(task.script().unwrap().clone(), config);
    let again = collect(&handle, &mut events, None).await;
    assert_eq!(results(&again), ["1 passed", "2 passed ai"]);

    tasks.learn(&task.id, &draft(&again)).unwrap();
    let task = tasks.get(&task.id).unwrap();
    screen.show(moved);
    let config = fast(screen.script(Mode::Background, &[]));
    let (handle, mut events) = run_script(task.script().unwrap().clone(), config);
    let third = collect(&handle, &mut events, None).await;
    assert_eq!(results(&third), ["1 passed", "2 passed"]);
}

#[tokio::test]
async fn a_check_only_looks_and_has_to_show_it() {
    let screen = Screen::new(shop());
    let words = "1. Verify that the form is empty\n2. Verify that the button is blue";
    let replies = [
        // It may not make it so, nor quote what is not there.
        "press #2",
        "pass \"The form is empty\"",
        "pass \"\"",
        "pass \"Log in\"",
        "fail \"It is grey.\"",
    ];
    let seen = run(&screen, words, &replies).await;
    assert_eq!(results(&seen), ["1 passed ai", "2 failed ai: It is grey."]);
    assert_eq!(screen.acts().len(), 0);
}

#[tokio::test]
async fn after_two_steps_that_could_not_be_done_it_waits_for_a_new_beginning() {
    let screen = Screen::new(shop());
    let words = "1. Press Apply\n2. Press Back\n3. Press Log in\n4. Go to the start\n5. Verify that \"Username\" is shown";
    let replies = ["fail \"no Apply\"", "fail \"no Back\"", "done"];
    let seen = run(&screen, words, &replies).await;
    assert_eq!(
        results(&seen),
        [
            "1 failed ai: no Apply",
            "2 failed ai: no Back",
            "3 not run: The steps before it could not be done.",
            "4 passed ai",
            "5 passed",
        ]
    );
}

#[tokio::test]
async fn what_only_the_person_can_do_is_said_and_the_rest_goes_on() {
    let mut state = shop();
    state["windows"][0]["content"]["elements"][0]["label"] = json!("Password");
    let screen = Screen::new(state);
    let words = "1. Type \"hunter2\" into Password\n2. Press Log in. Expected: \"Welcome, Ada\" is shown\n3. Press Add to cart";
    let seen = run(&screen, words, &[]).await;
    assert_eq!(
        results(&seen),
        [
            "1 needs a person: Only you can do this.",
            "2 passed",
            "3 passed",
        ]
    );
    // A question that nobody answers, or that they say no to.
    let mut state = shop();
    state["windows"][0]["content"]["elements"][1]["label"] = json!("Delete account");
    let screen = Screen::new(state);
    let words = "1. Press Delete account\n2. Verify that \"Username\" is shown";
    let mut config = fast(screen.script(Mode::Background, &[]));
    config.reader = Some(PlannerConfig::Scripted(vec!["none".into()]));
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    let seen = collect(&handle, &mut events, Some(false)).await;
    assert_eq!(
        results(&seen),
        // With AI: it read whether their words order that.
        ["1 needs a person ai: It needs your yes.", "2 passed"]
    );
    assert_eq!(screen.acts().len(), 0);
}

#[tokio::test]
async fn a_stop_keeps_what_there_is() {
    let screen = Screen::new(shop());
    let words = "1. Type \"ada\" into Username\n2. Verify that \"Never\" is shown\n3. Press Log in";
    let mut config = fast(screen.script(Mode::Background, &[]));
    config.limits.find_timeout = Duration::from_secs(20);
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    let mut seen = Vec::new();
    while let Some(event) = events.recv().await {
        if matches!(event, ActEvent::ScriptStep { n: 2, .. }) {
            handle.stop();
        }
        seen.push(event);
    }
    assert_eq!(ended(&seen).0, Outcome::Stopped);
    let Some(ActEvent::Finished { run_dir, .. }) = seen.last() else {
        panic!()
    };
    let file = std::fs::read(run_dir.join("results.json")).unwrap();
    let file: Value = serde_json::from_slice(&file).unwrap();
    assert_eq!(file["results"][0]["steps"].as_array().unwrap().len(), 1);
    // What ran passed, and it is still no test that passed.
    assert_eq!(file["results"][0]["outcome"], "failed");
    assert_eq!(file["results"][0]["error"], "The run ended early.");
    assert_eq!(screen.acts().len(), 1);
}

/// The time a person holds it is not the script's.
#[tokio::test]
async fn a_pause_does_not_use_up_the_time_of_a_script() {
    let screen = Screen::new(shop());
    let mut config = fast(screen.script(Mode::Background, &[]));
    config.limits.max_duration = Duration::from_secs(4);
    let words = "1. Type \"ada\" into Username\n2. Press Log in\n3. Press Add to cart. Expected: \"Out of stock\" is shown";
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    let hold = async {
        handle.pause();
        tokio::time::sleep(Duration::from_millis(4500)).await;
        handle.resume();
    };
    let (_, seen) = tokio::join!(hold, collect(&handle, &mut events, Some(false)));
    assert_eq!(results(&seen), ["1 passed", "2 passed", "3 passed"]);
}

/// "Test site:" on a line of its own says it without a model. With free words
/// beside it, the model reads what they mean.
#[tokio::test]
async fn on_its_test_site_a_script_pays_without_a_question() {
    for (saved, site, notes, page, asks) in [
        (
            false,
            "shop.example.com",
            "",
            "https://shop.example.com/pay",
            false,
        ),
        (
            false,
            "shop.example.com",
            "",
            "https://shop.example.org/pay",
            true,
        ),
        // Free words beside it can take it back.
        (
            false,
            "shop.example.com",
            "Note: this one is live, ask before you pay\n",
            "https://shop.example.com/pay",
            true,
        ),
        // A file says no yes, but on their own computer it reaches nobody.
        (
            true,
            "shop.example.com",
            "",
            "https://shop.example.com/pay",
            true,
        ),
        (
            true,
            "localhost:3000",
            "",
            "http://localhost:3000/pay",
            false,
        ),
    ] {
        let rows = json!([text("Mug", 0), control("push button", "Pay $18.00", 1)]);
        let mut pay = screen("Shop", rows, 0);
        pay["windows"][0]["content"]["url"] = json!(page);
        let screen = Screen::new(then(
            pay,
            "click",
            screen("Done", json!([text("Paid", 0)]), 40),
        ));
        let words = format!(
            "Pay test\nTest site: {site}\n{notes}1. Press Pay $18.00. Expected: \"Paid\" is shown\n2. Verify that \"Error\" is not shown"
        );
        let mut config = fast(screen.script(Mode::Background, &[]));
        config.saved_script = saved;
        config.reader = Some(PlannerConfig::Scripted(vec!["none".into()]));
        let (handle, mut events) = run_script(script(&words).unwrap(), config);
        let seen = collect(&handle, &mut events, Some(false)).await;
        let asked = seen.iter().any(|e| matches!(e, ActEvent::Confirm { .. }));
        assert_eq!(asked, asks, "{page} {notes}");
        assert_eq!(screen.acts().is_empty(), asks, "{page} {notes}");
    }
}

/// A script orders what it says, and a saved one is a file that orders nothing.
#[tokio::test]
async fn a_script_asks_before_it_cancels_what_it_does_not_say() {
    for (saved, step, orders, asks) in [
        (false, "Press Cancel this order", "cancel \"order\"", false),
        (false, "Press Cancel this order", "none", true),
        (false, "Press Refund", "none", true),
        (true, "Press Cancel this order", "cancel \"order\"", true),
    ] {
        let rows = json!([
            control("push button", "Cancel this order", 0),
            control("push button", "Refund", 1)
        ]);
        let mut page = screen("Shop", rows, 0);
        page["windows"][0]["content"]["url"] = json!("https://shop.example.com/a");
        let after = screen("Done", json!([text("It is over", 0)]), 40);
        let screen = Screen::new(then(page, "click", after));
        let words = format!(
            "1. {step}. Expected: \"It is over\" is shown\n2. Verify that \"Error\" is not shown"
        );
        let mut config = fast(screen.script(Mode::Background, &[]));
        config.saved_script = saved;
        config.reader = Some(PlannerConfig::Scripted(vec![orders.into()]));
        let (handle, mut events) = run_script(script(&words).unwrap(), config);
        let seen = collect(&handle, &mut events, Some(false)).await;
        let asked = seen.iter().any(|e| matches!(e, ActEvent::Confirm { .. }));
        assert_eq!(asked, asks, "{step} {orders} {saved}");
        assert_eq!(screen.acts().is_empty(), asks, "{step} {orders} {saved}");
    }
}

/// A pause while the words are waited for, longer than the wait.
#[tokio::test]
async fn what_is_expected_is_waited_for_again_after_a_pause() {
    let screen = Screen::new(shop());
    let mut config = fast(screen.script(Mode::Background, &[]));
    config.limits.find_timeout = Duration::from_millis(1500);
    let words =
        "1. Type \"ada\" into Username. Expected: \"Thank you\" is shown\n2. Verify that \"Thank you\" is shown";
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    let hold = async {
        while screen.acts().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        handle.pause();
        tokio::time::sleep(Duration::from_millis(2000)).await;
        handle.resume();
        tokio::time::sleep(Duration::from_millis(400)).await;
        screen.show(self::screen("Thanks", json!([text("Thank you", 0)]), 40));
    };
    let (_, seen) = tokio::join!(hold, collect(&handle, &mut events, Some(false)));
    assert_eq!(results(&seen), ["1 passed", "2 passed"]);
}

/// A model that answers nonsense fails the step that needs it, not the rest.
#[tokio::test]
async fn a_model_without_an_answer_fails_only_its_step() {
    let screen = Screen::new(shop());
    let words = "1. Type \"ada\" into Username\n2. Verify that the page looks right\n3. Press Log in. Expected: \"Welcome, Ada\" is shown";
    let seen = run(
        &screen,
        words,
        &["what?", "what?", "what?", "what?", "what?"],
    )
    .await;
    let results = results(&seen);
    assert!(results[1].starts_with("2 failed"), "{results:?}");
    assert_eq!((&*results[0], &*results[2]), ("1 passed", "3 passed"));
}

/// A step that takes several presses is one answer, also in a script. While it
/// only judges, a name presses nothing.
#[tokio::test]
async fn a_step_can_take_several_presses_in_one_answer() {
    let menu = |rows: Value, black| screen("Settings", rows, black);
    let first = json!([control("push button", "Language", 0)]);
    let open = json!([
        control("push button", "Language", 0),
        control("menu item", "Hindi", 1)
    ]);
    let last = json!([
        control("push button", "Language", 0),
        text("Hindi is set", 1),
        control("push button", "Undo", 2)
    ]);
    let state = then(
        menu(first, 0),
        "click",
        then(menu(open, 40), "click", menu(last, 80)),
    );
    let screen = Screen::new(state);
    let words = "1. Change the language to Hindi. Expected: the page says so\n2. Verify that \"Hindi is set\" is shown";
    let replies = [
        "press #1\npress \"Hindi\"\ndone \"x\"",
        "done \"x\"",
        "press \"Undo\"",
        "pass \"Hindi is set\"",
    ];
    let seen = run(&screen, words, &replies).await;
    assert_eq!(results(&seen), ["1 passed ai", "2 passed"]);
    assert_eq!(screen.acts().len(), 2);
}

/// Words that come up when the script's time is over are no pass.
#[tokio::test]
async fn what_comes_up_after_the_time_is_over_does_not_count() {
    let state = screen("Shop", json!([text("Loading", 0)]), 0);
    let screen = Screen::new(state);
    let mut config = fast(screen.script(Mode::Background, &[]));
    config.limits.find_timeout = Duration::from_secs(4);
    config.limits.max_duration = Duration::from_millis(1200);
    let words = "1. Verify that \"Loading\" is shown\n2. Verify that \"Thank you\" is shown";
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    let late = async {
        tokio::time::sleep(Duration::from_millis(2000)).await;
        screen.show(self::screen("Shop", json!([text("Thank you", 0)]), 40));
    };
    let (_, seen) = tokio::join!(late, collect(&handle, &mut events, Some(false)));
    assert_eq!(results(&seen), ["1 passed", "2 failed: It took too long."]);
}
