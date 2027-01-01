//! Test scripts that sign in, with logins a person saved and with made-up
//! ones: where a password may go, that it goes nowhere else, and what comes of
//! a list of them.
#![cfg(unix)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use clipy_local_act::{
    login_place, run_script, script, ActEvent, Login, LoginStore, Logins, Mode, Secret, StepOutcome,
};
use common::{collect, window, Screen};
use serde_json::{json, Value};

#[test]
fn fake_driver_main() {
    common::fake_driver_main();
}

const PASSWORD: &str = "correct-Horse-9!";
const PAGE: &str = "https://shop.example.com/login";

/// Made-up logins, and how often a password was asked for.
#[derive(Default)]
struct Store {
    logins: Vec<(Login, &'static str)>,
    asked: Mutex<Vec<String>>,
    /// What the window shows once it was asked: the file, and what goes in.
    meanwhile: Mutex<Option<(std::path::PathBuf, Value)>>,
}

impl LoginStore for Store {
    fn logins(&self) -> Vec<Login> {
        self.logins.iter().map(|(login, _)| login.clone()).collect()
    }

    fn password(&self, login: &Login) -> Option<Secret> {
        self.asked.lock().unwrap().push(login.name.clone());
        if let Some((file, state)) = self.meanwhile.lock().unwrap().take() {
            std::fs::write(file, state.to_string()).unwrap();
        }
        let found = self.logins.iter().find(|(l, _)| l == login)?;
        Some(Secret::new(found.1))
    }
}

fn store(logins: &[(&str, &str, &'static str)]) -> Arc<Store> {
    let logins = logins.iter().map(|(name, place, password)| {
        let login = Login {
            name: name.to_string(),
            place: login_place(place).unwrap(),
            username: format!("{}@example.com", name.replace(' ', ".")),
        };
        (login, *password)
    });
    Arc::new(Store {
        logins: logins.collect(),
        ..Store::default()
    })
}

fn row(role: &str, label: &str, i: u32, parent: u32) -> Value {
    json!({"role": role, "label": label, "enabled": true, "element_index": i, "parent_index": parent,
           "frame": {"x": 100, "y": 100 + 20 * i, "w": 100, "h": 20}})
}

/// A page with these rows in it: role and name. Its address is the browser's.
fn page(url: &str, rows: &[(&str, &str)], black: u32) -> Value {
    let mut all = vec![json!({"role": "AXWebArea", "label": "", "element_index": 0, "url": url})];
    for (i, (role, label)) in rows.iter().enumerate() {
        let i = i as u32 + 1;
        all.push(match *role {
            "password" => {
                let mut field = row("AXTextField", label, i, 0);
                field["subrole"] = json!("AXSecureTextField");
                field
            }
            role => row(role, label, i, 0),
        });
    }
    json!({"windows": [window(5, "Safari", "Shop", json!(all), black)], "cursor": {"x": 1, "y": 1}})
}

const FORM: &[(&str, &str)] = &[
    ("AXTextField", "Email"),
    ("password", "Password"),
    ("AXButton", "Log in"),
];

fn sign_in_page(url: &str) -> Value {
    page(url, FORM, 0)
}

fn then(mut state: Value, tool: &str, next: Value) -> Value {
    state["then"][tool] = next;
    state
}

/// Every text that the run typed.
fn typed(screen: &Screen) -> Vec<String> {
    let texts = screen.acts().into_iter().filter_map(|(tool, args)| {
        (tool == "type_text").then(|| args["text"].as_str().unwrap().to_string())
    });
    texts.collect()
}

async fn run(screen: &Screen, store: &Arc<Store>, words: &str) -> Vec<ActEvent> {
    let mut config = screen.script(Mode::Background, &[]);
    config.limits.find_timeout = Duration::from_millis(700);
    config.auto = true;
    config.full_auto = true;
    config.keep_text = true;
    config.logins = Some(Logins(store.clone()));
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    collect(&handle, &mut events, Some(false)).await
}

fn results(events: &[ActEvent]) -> Vec<String> {
    let line = |e: &ActEvent| match e {
        ActEvent::ScriptStep {
            n,
            outcome: Some(outcome),
            note,
            ..
        } => {
            let how = match outcome {
                StepOutcome::Passed => "passed",
                StepOutcome::Failed => "failed",
                StepOutcome::NeedsPerson => "needs a person",
                StepOutcome::NotRun => "not run",
            };
            let note = note.as_ref().map_or(String::new(), |n| format!(": {n}"));
            Some(format!("{n} {how}{note}"))
        }
        _ => None,
    };
    events.iter().filter_map(line).collect()
}

/// No event and no file of the run holds it. The script itself, which the
/// person can save, has what they wrote in it.
fn nowhere(screen: &Screen, events: &[ActEvent], secret: &str) {
    let made_up = secret == "nope-123";
    let told = |e: &&ActEvent| !made_up || !matches!(e, ActEvent::Repeatable { .. });
    let events: Vec<&ActEvent> = events.iter().filter(told).collect();
    let all = format!("{events:?}{}", serde_json::to_string(&events).unwrap());
    assert!(!all.contains(secret), "in an event");
    let mut dirs = vec![screen.dir.path().join("runs")];
    let mut files = 0;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            files += 1;
            let bytes = std::fs::read(&path).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(secret), "in {}", path.display());
        }
    }
    assert!(files >= 3);
}

const SIGN_IN: &str =
    "1. Sign in as admin. Expected: \"Welcome\" is shown\n2. Verify that \"Orders\" is shown";

#[tokio::test]
async fn it_signs_in_with_a_saved_login_and_tells_nobody() {
    let home = page(
        "https://shop.example.com/",
        &[("AXStaticText", "Welcome"), ("AXLink", "Orders")],
        40,
    );
    let screen = Screen::new(then(sign_in_page(PAGE), "click", home));
    let store = store(&[("admin", "shop.example.com", PASSWORD)]);
    let seen = run(&screen, &store, SIGN_IN).await;
    assert_eq!(results(&seen), ["1 passed", "2 passed"]);
    assert_eq!(typed(&screen), ["admin@example.com", PASSWORD]);
    nowhere(&screen, &seen, PASSWORD);
    assert!(!seen.iter().any(|e| matches!(e, ActEvent::Thinking)));

    // What is saved of it says only who.
    let draft = seen.iter().find_map(|e| match e {
        ActEvent::Repeatable { draft, .. } => draft.clone(),
        _ => None,
    });
    let draft = serde_json::to_string(&draft.unwrap()).unwrap();
    assert!(!draft.contains(PASSWORD) && !draft.contains("admin@example.com"));
}

/// Look-alikes, pages inside the page, and fields that are not what they seem.
#[tokio::test]
async fn a_password_goes_only_to_its_own_site() {
    let store = store(&[("admin", "shop.example.com", PASSWORD)]);
    let form = |rows: &[(&str, &str)]| page(PAGE, rows, 0);
    let mut inner = sign_in_page(PAGE);
    let elements = inner["windows"][0]["content"]["elements"].as_array_mut();
    let elements = elements.unwrap();
    let mut frame = row("AXWebArea", "", 9, 0);
    frame["url"] = json!("https://login.evil.example/");
    for field in &mut elements[1..] {
        field["parent_index"] = json!(9);
    }
    elements.insert(1, frame);
    let mut nowhere_known = sign_in_page(PAGE);
    nowhere_known["windows"][0]["content"]["elements"][0]["url"] = json!(null);
    let cases = [
        (
            "look-alike",
            sign_in_page("https://shop.example.com.evil.example/login"),
        ),
        (
            "other letters",
            sign_in_page("https://shop.ex\u{430}mple.com/login"),
        ),
        (
            "name in front",
            sign_in_page("https://shop.example.com@evil.example/login"),
        ),
        ("part of it", sign_in_page("https://example.com/login")),
        ("below it", sign_in_page("https://x.shop.example.com/login")),
        (
            "other port",
            sign_in_page("https://shop.example.com:8443/login"),
        ),
        (
            "in the clear",
            sign_in_page("http://shop.example.com/login"),
        ),
        ("a file", sign_in_page("file:///shop.example.com/login")),
        ("no address", nowhere_known),
        ("a page inside", inner),
        (
            "shows its text",
            form(&[
                ("AXTextField", "Email"),
                ("AXTextField", "Password"),
                ("AXButton", "Log in"),
            ]),
        ),
        (
            "a new one",
            form(&[
                ("AXTextField", "Email"),
                ("password", "New password"),
                ("AXButton", "Continue"),
            ]),
        ),
        (
            "a card",
            form(&[
                ("AXTextField", "Name"),
                ("password", "Security code"),
                ("AXButton", "Continue"),
            ]),
        ),
        (
            "a sign-up",
            form(&[
                ("AXTextField", "Email"),
                ("password", "Password"),
                ("password", "Repeat it"),
                ("AXButton", "Continue"),
            ]),
        ),
    ];
    for (name, state) in cases {
        let screen = Screen::new(state);
        let seen = run(&screen, &store, SIGN_IN).await;
        let first = &results(&seen)[0];
        assert!(first.starts_with("1 needs a person: "), "{name}: {first}");
        assert_eq!(typed(&screen).len(), 0, "{name}");
    }
    assert!(store.asked.lock().unwrap().is_empty());
}

/// The page changes between the username and the password.
#[tokio::test]
async fn the_address_is_looked_at_again_before_the_password() {
    let store = store(&[("admin", "shop.example.com", PASSWORD)]);
    let other = sign_in_page("https://evil.example/login");
    let screen = Screen::new(then(sign_in_page(PAGE), "type_text", other));
    let seen = run(&screen, &store, SIGN_IN).await;
    let why = "1 needs a person: \"admin\" is saved for https://shop.example.com, and this is evil.example.";
    assert_eq!(results(&seen)[0], why);
    assert_eq!(typed(&screen), ["admin@example.com"]);
    assert!(store.asked.lock().unwrap().is_empty());
}

/// The system can ask the person for the password, and a second field comes up
/// in that time.
#[tokio::test]
async fn the_whole_form_is_looked_at_again_before_the_password() {
    let store = store(&[("admin", "shop.example.com", PASSWORD)]);
    let screen = Screen::new(sign_in_page(PAGE));
    let mut rows = FORM.to_vec();
    rows.insert(2, ("password", "Password once more"));
    let file = screen.dir.path().join("state.json");
    *store.meanwhile.lock().unwrap() = Some((file, page(PAGE, &rows, 10)));
    let seen = run(&screen, &store, SIGN_IN).await;
    let first = &results(&seen)[0];
    assert!(first.contains("more than one password"), "{first}");
    assert_eq!(store.asked.lock().unwrap().len(), 1);
    assert_eq!(typed(&screen), ["admin@example.com"]);
}

/// A check that comes up in that time ends all sign-ins, also when it is gone
/// again.
#[tokio::test]
async fn a_check_that_comes_up_before_the_password_ends_all_sign_ins() {
    let store = store(&[("admin", "shop.example.com", PASSWORD)]);
    let screen = Screen::new(sign_in_page(PAGE));
    let mut rows = vec![("AXStaticText", "Verify you are human")];
    rows.extend(FORM);
    let file = screen.dir.path().join("state.json");
    *store.meanwhile.lock().unwrap() = Some((file, page(PAGE, &rows, 10)));
    let words = "1. Sign in as admin\n2. Press Log in\n3. Sign in as admin";
    let mut state = page(PAGE, &rows, 10);
    state["then"]["click"] = sign_in_page(PAGE);
    if let Some((_, there)) = &mut *store.meanwhile.lock().unwrap() {
        *there = state;
    }
    let seen = run(&screen, &store, words).await;
    let why = "The site checks that a person is there.";
    let results = results(&seen);
    assert!(results[0].ends_with(why), "{results:?}");
    assert_eq!(results[2], format!("3 needs a person: {why}"));
    assert_eq!(store.asked.lock().unwrap().len(), 1);
    assert_eq!(typed(&screen), ["admin@example.com"]);
}

/// A saved login opens no system prompt and no password manager.
#[tokio::test]
async fn a_login_goes_into_no_prompt_and_no_password_manager() {
    for (app, title) in [
        ("Notes", "Authentication required"),
        ("Notes", "Notes wants to make changes"),
        ("SecurityAgent", "SecurityAgent"),
        ("1Password", "1Password"),
        ("Bitwarden", "Unlock"),
    ] {
        let store = store(&[("admin", app, PASSWORD)]);
        let mut state = page("", FORM, 0);
        state["windows"][0]["app_name"] = json!(app);
        state["windows"][0]["title"] = json!(title);
        state["windows"][0]["content"]["elements"][0] =
            json!({"role": "AXGroup", "label": "", "element_index": 0});
        let screen = Screen::new(state);
        let seen = run(&screen, &store, SIGN_IN).await;
        let first = &results(&seen)[0];
        assert_eq!(
            first, "1 needs a person: Only you can sign in here.",
            "{app}: {title}"
        );
        assert!(typed(&screen).is_empty() && store.asked.lock().unwrap().is_empty());
    }
}

/// The page asks for the username first. That it asks for the password again
/// after that does not get it a second one.
#[tokio::test]
async fn it_goes_through_two_pages_and_types_a_password_once() {
    let store = store(&[("admin", "shop.example.com", PASSWORD)]);
    let first = page(PAGE, &[("AXTextField", "Email"), ("AXButton", "Next")], 0);
    let second = [("password", "Password"), ("AXButton", "Sign in")];
    let again = page(PAGE, &second, 20);
    let state = then(
        first,
        "click",
        then(page(PAGE, &second, 10), "click", again),
    );
    // Its second page says who it is about.
    let mut state = state;
    state["then"]["click"]["windows"][0]["title"] = json!("admin@example.com");
    let screen = Screen::new(state);
    let seen = run(
        &screen,
        &store,
        "1. Sign in as admin\n2. Verify that \"Orders\" is shown",
    )
    .await;
    assert_eq!(
        results(&seen)[0],
        "1 failed: The page still asks for the password."
    );
    assert_eq!(typed(&screen), ["admin@example.com", PASSWORD]);
}

/// A made-up password stands in the script and goes to the script's own site.
#[tokio::test]
async fn a_made_up_password_goes_to_the_site_the_script_names() {
    let none = Arc::new(Store::default());
    let steps = "1. Type \"ada\" into Email\n2. Type \"nope-123\" into Password\n3. Press Log in. Expected: \"Wrong password\" is shown";
    let wrong = page(
        PAGE,
        &[("AXStaticText", "Wrong password"), ("password", "Password")],
        30,
    );
    let state = then(sign_in_page(PAGE), "click", wrong);
    let screen = Screen::new(state.clone());
    let seen = run(
        &screen,
        &none,
        &format!("Sign-in\nTest site: shop.example.com\n{steps}"),
    )
    .await;
    assert_eq!(results(&seen), ["1 passed", "2 passed", "3 passed"]);
    assert_eq!(typed(&screen), ["ada", "nope-123"]);
    nowhere(&screen, &seen, "nope-123");

    // Without a site, and on another one, it is the person's to type.
    for (words, state) in [
        (steps.to_string(), state),
        (
            format!("Sign-in\nTest site: shop.example.com\n{steps}"),
            sign_in_page("https://evil.example/login"),
        ),
    ] {
        let screen = Screen::new(state);
        let seen = run(&screen, &none, &words).await;
        assert_eq!(results(&seen)[1], "2 needs a person: Only you can do this.");
        assert_eq!(typed(&screen), ["ada"]);
    }
}

/// Two that work, a wrong password and a locked one, each with its own result.
#[tokio::test]
async fn a_list_of_logins_gives_each_its_own_result() {
    let store = store(&[
        ("admin", "shop.example.com", PASSWORD),
        ("free user", "shop.example.com", "free-Pass-1!"),
        ("locked user", "shop.example.com", "lock-Pass-1!"),
    ]);
    let home = |who: &str, black| {
        let rows = [("AXStaticText", who), ("AXButton", "Log out")];
        page("https://shop.example.com/", &rows, black)
    };
    let says = |what: &'static str, black| {
        let mut rows = vec![("AXStaticText", what)];
        rows.extend(FORM);
        page(PAGE, &rows, black)
    };
    let form = || sign_in_page(PAGE);
    // Each click leads to the next: log in, log out, log in, ...
    let locked = then(form(), "click", says("This account is locked.", 60));
    let wrong = then(says("Wrong password.", 50), "click", locked.clone());
    let free = then(
        home("Upgrade to Pro", 40),
        "click",
        then(form(), "click", wrong),
    );
    let state = then(
        form(),
        "click",
        then(
            home("Welcome, Admin", 30),
            "click",
            then(form(), "click", free),
        ),
    );
    let screen = Screen::new(state);
    let words = "Sign-in\nTest site: shop.example.com\nLogins:\n- admin -> \"Welcome, Admin\" is shown\n- free user -> \"Upgrade to Pro\" is shown\n- bob / nope-123 -> \"Wrong password\" is shown\n- locked user -> \"This account is locked\" is shown\n1. Sign in with each login\n2. Press Log out";
    let seen = run(&screen, &store, words).await;
    let results = results(&seen);
    assert_eq!(
        results[..5],
        ["1 passed", "2 passed", "3 passed", "4 passed", "5 passed"]
    );
    assert_eq!(results[5], "6 passed: Nobody was signed in.");
    let typed = typed(&screen);
    let passwords: Vec<&str> = typed
        .iter()
        .skip(1)
        .step_by(2)
        .map(String::as_str)
        .collect();
    assert_eq!(passwords[..3], [PASSWORD, "free-Pass-1!", "nope-123"]);
    for secret in passwords {
        nowhere(&screen, &seen, secret);
    }
}

/// A site that wants to see a person, or has had enough, is left alone.
#[tokio::test]
async fn it_stops_when_the_site_has_had_enough() {
    let store = store(&[
        ("admin", "shop.example.com", PASSWORD),
        ("free user", "shop.example.com", "free-Pass-1!"),
    ]);
    for (says, why) in [
        (
            "Please confirm you are human",
            "The site checks that a person is there.",
        ),
        (
            "Too many attempts. Try again later.",
            "The site takes no more sign-ins for now.",
        ),
        (
            "Your account has been locked.",
            "The site locked this login.",
        ),
    ] {
        let mut rows = vec![("AXStaticText", says)];
        rows.extend(FORM);
        let screen = Screen::new(then(sign_in_page(PAGE), "click", page(PAGE, &rows, 30)));
        let words = "1. Sign in as admin\n2. Sign in as free user";
        let seen = run(&screen, &store, words).await;
        assert_eq!(
            results(&seen),
            [
                format!("1 needs a person: {why}"),
                format!("2 needs a person: {why}")
            ]
        );
        assert_eq!(typed(&screen).len(), 2, "{says}");
    }
}

/// A script about a locked login goes on with the others, and never tries that
/// one again.
#[tokio::test]
async fn a_login_that_is_locked_as_expected_is_not_tried_again() {
    let store = store(&[
        ("locked user", "shop.example.com", PASSWORD),
        ("admin", "shop.example.com", "free-Pass-1!"),
    ]);
    let mut rows = vec![("AXStaticText", "This account is locked.")];
    rows.extend(FORM);
    let home = page(
        "https://shop.example.com/",
        &[("AXStaticText", "Welcome"), ("AXLink", "Orders")],
        40,
    );
    let locked = then(page(PAGE, &rows, 30), "click", home);
    let screen = Screen::new(then(sign_in_page(PAGE), "click", locked));
    let words = "1. Sign in as locked user. Expected: \"This account is locked\" is shown\n2. Sign in as locked user\n3. Sign in as admin. Expected: \"Welcome\" is shown";
    let seen = run(&screen, &store, words).await;
    assert_eq!(
        results(&seen),
        [
            "1 passed",
            "2 needs a person: The site locked this login.",
            "3 passed"
        ]
    );
    assert_eq!(typed(&screen).len(), 4);
    assert_eq!(*store.asked.lock().unwrap(), ["locked user", "admin"]);
}

/// A page that shows the password after all.
#[tokio::test]
async fn a_password_that_is_shown_is_taken_out_and_its_video_too() {
    let mut shows = page(
        PAGE,
        &[("AXTextField", "Password"), ("AXButton", "Log in")],
        30,
    );
    shows["windows"][0]["content"]["elements"][1]["value"] = json!(PASSWORD);
    it_is_taken_out(PASSWORD, shows).await;
    // A short one, in words of the page.
    let mut rows = vec![("AXStaticText", "Your password 7Kq2 is too weak.")];
    rows.extend(FORM);
    it_is_taken_out("7Kq2", page(PAGE, &rows, 30)).await;
    // A look writes single spaces, and cuts what is long.
    let mut rows = vec![("AXStaticText", "It was correct  horse 9 before")];
    rows.extend(FORM);
    it_is_taken_out("correct  horse 9", page(PAGE, &rows, 30)).await;
    let long = format!("{} {PASSWORD}", "word ".repeat(31).trim());
    let mut rows = vec![("AXStaticText", long.as_str())];
    rows.extend(FORM);
    it_is_taken_out(PASSWORD, page(PAGE, &rows, 30)).await;
}

async fn it_is_taken_out(password: &'static str, shows: Value) {
    let store = store(&[("admin", "shop.example.com", password)]);
    let screen = Screen::new(then(sign_in_page(PAGE), "click", shows));
    let mut config = screen.script(Mode::Background, &["fail \"no\""]);
    config.limits.find_timeout = Duration::from_millis(700);
    config.auto = true;
    config.full_auto = true;
    config.record = true;
    config.logins = Some(Logins(store.clone()));
    let words = "1. Sign in as admin\n2. Verify that the page looks right";
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    let seen = collect(&handle, &mut events, Some(false)).await;
    nowhere(&screen, &seen, password);
    nowhere(&screen, &seen, &password.replace("  ", " "));
    let Some(ActEvent::Finished { video, run_dir, .. }) = seen.last() else {
        panic!()
    };
    assert!(video.is_none() && !run_dir.join("recording.mp4").exists());
}

#[test]
fn what_a_login_can_be_for() {
    for (text, place) in [
        ("shop.example.com", Some("https://shop.example.com")),
        (
            "https://www.shop.example.com/login?x=1",
            Some("https://shop.example.com"),
        ),
        (
            "SHOP.example.com:8443",
            Some("https://shop.example.com:8443"),
        ),
        ("localhost:3000", Some("http://localhost:3000")),
        (
            "http://staging.example.com",
            Some("http://staging.example.com"),
        ),
        ("Notes", Some("Notes")),
        ("Acme.app", Some("Acme")),
        ("Acme Mail.exe", Some("Acme Mail")),
        ("Safari.app", None),
        ("shop.vercel.app", Some("https://shop.vercel.app")),
        ("https://acme.app", Some("https://acme.app")),
        ("Safari", None),
        ("Google Chrome", None),
        ("https://user:pass@shop.example.com", None),
        ("ftp://shop.example.com", None),
        ("", None),
    ] {
        assert_eq!(login_place(text).as_deref(), place, "{text}");
    }
}

/// It stands there before anything is typed, or came of a step like any other.
#[tokio::test]
async fn a_check_that_is_there_already_stops_it_too() {
    let store = store(&[("admin", "shop.example.com", PASSWORD)]);
    let with = |says: &'static str, black| {
        let mut rows = vec![("AXStaticText", says)];
        rows.extend(FORM);
        page(PAGE, &rows, black)
    };
    for (says, why) in [
        (
            "Verify you are human",
            "The site checks that a person is there.",
        ),
        (
            "Too many attempts. Try again later.",
            "The site takes no more sign-ins for now.",
        ),
        (
            "Your account has been locked.",
            "The site locked this login.",
        ),
    ] {
        let screen = Screen::new(with(says, 0));
        let words = "1. Sign in as admin\n2. Sign in as admin";
        let seen = run(&screen, &store, words).await;
        let stopped = |n: u32| format!("{n} needs a person: {why}");
        assert_eq!(results(&seen), [stopped(1), stopped(2)]);
        assert!(typed(&screen).is_empty(), "{says}");
    }
    assert!(store.asked.lock().unwrap().is_empty());

    // A badge that many sites have, and help for a locked account.
    for says in ["Protected by reCAPTCHA", "Account locked? Get help"] {
        let home = page(
            "https://shop.example.com/",
            &[("AXStaticText", "Welcome"), ("AXLink", "Orders")],
            40,
        );
        let screen = Screen::new(then(with(says, 0), "click", home));
        let seen = run(&screen, &store, SIGN_IN).await;
        assert_eq!(results(&seen)[0], "1 passed", "{says}");
    }

    // Typed step by step.
    for (says, why) in [
        (
            "Verify you are human",
            "The site checks that a person is there.",
        ),
        (
            "Your account has been locked.",
            "The site locked this login.",
        ),
    ] {
        let screen = Screen::new(then(sign_in_page(PAGE), "click", with(says, 30)));
        let words = "Test site: shop.example.com\n1. Type \"nope-123\" into Password\n2. Press Log in\n3. Type \"nope-456\" into Password\n4. Sign in as admin";
        let seen = run(&screen, &store, words).await;
        let results = results(&seen);
        assert_eq!(results[2], format!("3 needs a person: {why}"));
        assert_ne!(results[3], "4 passed");
        assert_eq!(typed(&screen), ["nope-123"], "{says}");
    }
}

/// What cannot be kept out of the results is not typed.
#[tokio::test]
async fn a_made_up_password_goes_only_into_a_field_called_one() {
    let none = Arc::new(Store::default());
    for (field, goes) in [("Passphrase", true), ("Access word", false)] {
        let rows = [("password", field), ("AXButton", "Log in")];
        let screen = Screen::new(page(PAGE, &rows, 0));
        let words = format!(
            "Test site: shop.example.com\n1. Type \"nope-123\" into {field}\n2. Verify that \"Error\" is not shown"
        );
        let seen = run(&screen, &none, &words).await;
        assert_eq!(typed(&screen).len(), usize::from(goes), "{field}");
        if goes {
            nowhere(&screen, &seen, "nope-123");
        } else {
            assert!(results(&seen)[0].starts_with("1 needs a person: It hides what is typed."));
        }
    }
}

/// What a step expects can hold the made-up password too.
#[tokio::test]
async fn a_made_up_password_that_is_expected_somewhere_is_hidden_as_well() {
    let none = Arc::new(Store::default());
    let screen = Screen::new(sign_in_page(PAGE));
    let words = "Test site: shop.example.com\n1. Type \"nope-123\" into Password. Expected: the field holds nope-123\n2. Verify that \"nope-123\" is shown\n3. Press nope-123";
    let mut config = screen.script(Mode::Background, &["fail \"no\"", "fail \"no\""]);
    config.limits.find_timeout = Duration::from_millis(300);
    config.auto = true;
    config.full_auto = true;
    config.logins = Some(Logins(none));
    let (handle, mut events) = run_script(script(words).unwrap(), config);
    let seen = collect(&handle, &mut events, Some(false)).await;
    assert_eq!(typed(&screen), ["nope-123"]);
    assert!(
        results(&seen)[1].contains("••• is not there")
            || results(&seen)[1].contains("\"•••\" is not there"),
        "{:?}",
        results(&seen)
    );
    nowhere(&screen, &seen, "nope-123");
}

/// The same name for two sites, and a badge on the page behind the sign-in.
#[tokio::test]
async fn the_login_of_this_site_is_used_and_a_badge_stops_nothing() {
    let store = store(&[
        ("Admin", "other.example.com", "other-Pass-1!"),
        ("admin", "shop.example.com", PASSWORD),
    ]);
    let rows = [
        ("AXStaticText", "Welcome"),
        ("AXLink", "Orders"),
        ("AXStaticText", "Protected by reCAPTCHA"),
    ];
    let home = page("https://shop.example.com/", &rows, 40);
    let screen = Screen::new(then(sign_in_page(PAGE), "click", home));
    let seen = run(&screen, &store, SIGN_IN).await;
    assert_eq!(results(&seen), ["1 passed", "2 passed"]);
    assert_eq!(typed(&screen), ["admin@example.com", PASSWORD]);
}

/// Why the video of this run is sent nowhere, if it is not.
fn stays_here(events: &[ActEvent]) -> Value {
    let Some(ActEvent::Finished { run_dir, .. }) = events.last() else {
        panic!("the run did not end");
    };
    let file = std::fs::read(run_dir.join("results.json")).unwrap();
    let file: Value = serde_json::from_slice(&file).unwrap();
    file["results"][0]["staysHere"].clone()
}

#[tokio::test]
async fn a_run_says_whether_its_video_may_leave_this_computer() {
    let saved = store(&[("admin", "shop.example.com", PASSWORD)]);
    let home = |words: &str| page(PAGE, &[("AXButton", "Log out"), ("AXStaticText", words)], 9);

    // A saved login: its username was typed where it can be read.
    let screen = Screen::new(then(sign_in_page(PAGE), "press_key", home("Hello")));
    let seen = run(
        &screen,
        &saved,
        "1. Sign in as admin\n2. Verify that \"Hello\" is shown",
    )
    .await;
    assert_eq!(stays_here(&seen), "login");

    // It was signed in before, and the page says as whom.
    let screen = Screen::new(home("Signed in as Admin@example.com"));
    let look = "1. Verify that \"Signed in\" is shown\n2. Verify that \"Log out\" is shown";
    let seen = run(&screen, &saved, look).await;
    assert_eq!(stays_here(&seen), "login");

    // Nobody's login, and nothing of a password.
    let screen = Screen::new(home("Welcome"));
    let seen = run(
        &screen,
        &saved,
        "1. Verify that \"Welcome\" is shown\n2. Verify that \"Log out\" is shown",
    )
    .await;
    assert_eq!(stays_here(&seen), Value::Null);

    // The script's own password, in a field that does not hide it.
    let screen = Screen::new(page(PAGE, &[("AXTextField", "Notes")], 0));
    let words = "Site: shop.example.com\nPassword: hunter2x\n1. Type \"hunter2x\" into Notes\n2. Verify that \"Notes\" is shown";
    let seen = run(&screen, &saved, words).await;
    assert_eq!(typed(&screen), ["hunter2x"], "{:?}", results(&seen));
    assert_eq!(stays_here(&seen), "password");
}
