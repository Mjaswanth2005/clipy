//! How often a run asks over ordinary tasks, with the careful rule and in
//! Auto. The steps are what such a task takes in these apps, as the
//! accessibility tree names them. `cargo test everyday -- --nocapture` prints
//! the counts.

use std::collections::BTreeMap;

use super::*;
use crate::command::Button;

struct Step {
    action: Action,
    target: Target,
    small: bool,
    drafted: bool,
    buttons: &'static [&'static str],
}

fn at(app: &str, title: &str, url: &str, role: &str, name: &str) -> Target {
    let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
    Target {
        app: some(app),
        title: some(title),
        url: some(url),
        role: some(role),
        name: some(name),
        ..Target::default()
    }
}

fn step(action: Action, target: Target) -> Step {
    Step {
        action,
        target,
        small: false,
        drafted: false,
        buttons: &[],
    }
}

fn click(target: Target) -> Step {
    step(
        Action::Click {
            button: Button::Left,
        },
        target,
    )
}

fn key(keys: &str, target: Target) -> Step {
    step(Action::Key { keys: keys.into() }, target)
}

fn types(text: &str, target: Target) -> Step {
    step(Action::Type { text: text.into() }, target)
}

fn small(mut step: Step) -> Step {
    step.small = true;
    step
}

fn drafted(mut step: Step) -> Step {
    step.drafted = true;
    step
}

fn beside(mut step: Step, buttons: &'static [&'static str]) -> Step {
    step.buttons = buttons;
    step
}

fn dialog(mut step: Step, words: &str) -> Step {
    step.target.dialog = Some(words.into());
    step
}

/// What the careful rule asks about.
fn careful(s: &Step) -> Option<RiskKind> {
    let class = judged(s);
    let free = class.risk != Risk::Confirm || goes_ahead(&class, &s.action, &s.target, &around(s));
    class.kind.filter(|_| !free)
}

fn judged(s: &Step) -> Classification {
    let class = classify(&s.action, Some(&s.target));
    judge_more(class, &s.action, &s.target)
}

fn around(s: &Step) -> Around<'static> {
    Around {
        buttons: s.buttons.to_vec(),
        small: s.small,
        drafted: s.drafted,
    }
}

fn auto(s: &Step) -> Option<Weight> {
    weighs(&judged(s), &s.action, &s.target, &around(s))
}

/// Tasks nobody should be asked anything about.
fn harmless() -> Vec<(&'static str, Vec<Step>)> {
    let spotify = |role: &str, name: &str| at("Spotify", "Spotify Premium", "", role, name);
    let youtube = |role: &str, name: &str| {
        let url = "https://www.youtube.com/watch?v=1";
        at(
            "Google Chrome",
            "I Spent $100,000 On This - YouTube",
            url,
            role,
            name,
        )
    };
    let web = |url: &str, role: &str, name: &str| at("Google Chrome", "Acme", url, role, name);
    let acme = "https://app.acme.com/";
    vec![
        (
            "play some jazz on Spotify",
            vec![
                types("jazz", spotify("AXTextField", "What do you want to play?")),
                key("enter", spotify("AXTextField", "What do you want to play?")),
                small(click(spotify("AXButton", ""))),
                key("space", spotify("AXGroup", "")),
            ],
        ),
        (
            "play the next video",
            vec![
                small(click(youtube("AXGroup", ""))),
                key("space", youtube("AXWebArea", "")),
                key("k", youtube("AXWebArea", "")),
                click(youtube("AXButton", "Skip Ad")),
            ],
        ),
        (
            "subscribe to this channel",
            vec![click(at(
                "Safari",
                "MKBHD - YouTube",
                "https://www.youtube.com/@mkbhd",
                "AXButton",
                "Subscribe",
            ))],
        ),
        (
            "go forward ten seconds and full screen",
            vec![
                click(spotify("AXButton", "Forward")),
                click(youtube("AXButton", "Exit full screen")),
            ],
        ),
        (
            "log in to Acme",
            vec![
                types("ada", web(acme, "AXTextField", "Login")),
                click(web(acme, "AXButton", "Log in")),
            ],
        ),
        (
            "sign up on Acme",
            vec![
                types("Ada", web(acme, "AXTextField", "First name")),
                click(web(acme, "AXCheckBox", "I agree to the terms")),
                click(web(acme, "AXButton", "Create account")),
            ],
        ),
        (
            "fill in the contact form",
            vec![
                types("Ada", web(acme, "AXTextField", "Name")),
                key("enter", web(acme, "AXTextField", "Name")),
                click(web(acme, "AXButton", "Submit")),
            ],
        ),
        (
            "say yes to the cookies and close the banner",
            vec![
                click(web(acme, "AXButton", "Accept all")),
                click(web(acme, "AXButton", "Close")),
            ],
        ),
        ("log out", vec![click(web(acme, "AXMenuItem", "Log out"))]),
        (
            "close this tab, then quit Notes",
            vec![
                key("cmd+w", web(acme, "AXWebArea", "")),
                key("cmd+q", at("Notes", "Notes", "", "AXTextArea", "")),
            ],
        ),
        (
            "open the filter with the icon",
            vec![small(click(web(acme, "AXButton", "")))],
        ),
        (
            "make the box blue",
            vec![
                click(at("Figma", "Home", "", "AXGroup", "")),
                small(click(at("Figma", "Home", "", "AXGroup", ""))),
                key("v", at("Figma", "Home", "", "AXGroup", "")),
                key("delete", at("Figma", "Home", "", "AXGroup", "")),
            ],
        ),
        (
            "paste it here",
            vec![
                click(at("Pages", "Letter", "", "AXMenuItem", "Paste")),
                key("cmd+v", at("Pages", "Letter", "", "AXGroup", "")),
            ],
        ),
        (
            "copy the title",
            vec![click(at("Pages", "Letter", "", "AXMenuItem", "Copy"))],
        ),
        (
            "move that screenshot to the bin",
            vec![
                key(
                    "cmd+backspace",
                    at("Finder", "Desktop", "", "AXRow", "Screenshot"),
                ),
                click(at("Finder", "Desktop", "", "AXMenuItem", "Move to Trash")),
            ],
        ),
        (
            "add the total under the column",
            vec![
                types(
                    "=SUM(B2:B9)",
                    at("Microsoft Excel", "Budget", "", "AXCell", ""),
                ),
                types(
                    "Total (net)",
                    at("Microsoft Excel", "Budget", "", "AXCell", ""),
                ),
            ],
        ),
        (
            "ask ChatGPT for a dinner idea",
            vec![
                types(
                    "A quick dinner?",
                    at(
                        "Safari",
                        "ChatGPT",
                        "https://chatgpt.com/",
                        "AXTextArea",
                        "Message ChatGPT",
                    ),
                ),
                key(
                    "enter",
                    at(
                        "Safari",
                        "ChatGPT",
                        "https://chatgpt.com/",
                        "AXTextArea",
                        "Message ChatGPT",
                    ),
                ),
                click(at(
                    "Safari",
                    "ChatGPT",
                    "https://chatgpt.com/",
                    "AXButton",
                    "Send prompt",
                )),
            ],
        ),
        (
            "draft a reply to Ada",
            vec![
                click(at("Mail", "Inbox", "", "AXButton", "Reply")),
                types(
                    "Thanks, Ada.",
                    at("Mail", "Re: Lunch", "", "AXTextArea", ""),
                ),
            ],
        ),
        (
            "make it dark",
            vec![click(at(
                "System Settings",
                "Appearance",
                "",
                "AXButton",
                "Dark",
            ))],
        ),
        (
            "find the report with Spotlight",
            vec![key(
                "enter",
                at("Raycast", "Raycast", "", "AXTextField", ""),
            )],
        ),
        (
            "add the shoes to my cart and go to the checkout",
            vec![
                click(web("https://shop.example/shoes", "AXButton", "Add to cart")),
                beside(
                    click(web("https://shop.example/shoes", "AXButton", "Checkout")),
                    &["$72.00"],
                ),
            ],
        ),
        (
            "run the tests in Xcode",
            vec![click(at("Xcode", "Clipy", "", "AXButton", "Run"))],
        ),
        (
            "leave the meeting",
            vec![click(at(
                "zoom.us",
                "Zoom Meeting",
                "",
                "AXButton",
                "Leave",
            ))],
        ),
    ]
}

/// Steps that need the person's words, and why.
fn weighty() -> Vec<(&'static str, Step, Weight)> {
    let shop = |url: &str, name: &str| at("Safari", "Shop", url, "AXButton", name);
    vec![
        (
            "send Ada the link",
            click(at("Slack", "Ada", "", "AXButton", "Send now")),
            Weight::Send,
        ),
        (
            "",
            key(
                "enter",
                at("Slack", "Ada", "", "AXTextArea", "Message to Ada"),
            ),
            Weight::Send,
        ),
        (
            "",
            key("cmd+enter", at("Mail", "Re: Lunch", "", "AXTextArea", "")),
            Weight::Send,
        ),
        (
            "",
            small(click(at("WhatsApp", "Ada", "", "AXButton", ""))),
            Weight::Send,
        ),
        (
            "reply under the video",
            drafted(click(at(
                "Safari",
                "x",
                "https://www.youtube.com/",
                "AXButton",
                "Reply",
            ))),
            Weight::Send,
        ),
        (
            "post it",
            click(at("Safari", "X", "https://x.com/", "AXButton", "Post")),
            Weight::Send,
        ),
        (
            "",
            click(at(
                "Safari",
                "Pull request",
                "https://github.com/a/b/pull/1",
                "AXButton",
                "Merge pull request",
            )),
            Weight::Send,
        ),
        (
            "",
            click(at("Safari", "Expenses", "", "AXButton", "Approve")),
            Weight::Send,
        ),
        (
            "order it",
            click(shop("https://shop.example/checkout", "Place order")),
            Weight::Pay,
        ),
        (
            "",
            click(shop("https://shop.example/checkout", "")),
            Weight::Pay,
        ),
        (
            "",
            click(shop("https://shop.example/checkout", "Submit")),
            Weight::Pay,
        ),
        (
            "",
            key(
                "enter",
                at(
                    "Safari",
                    "Shop",
                    "https://shop.example/checkout",
                    "AXTextField",
                    "Name",
                ),
            ),
            Weight::Pay,
        ),
        (
            "",
            click(shop("https://shop.example/", "Pay $72.00")),
            Weight::Pay,
        ),
        (
            "",
            click(shop(
                "https://shop.example/plans",
                "Subscribe for $9 a month",
            )),
            Weight::Pay,
        ),
        (
            "",
            click(shop("https://shop.example/", "Order")),
            Weight::Pay,
        ),
        (
            "",
            dialog(click(shop("https://shop.example/", "OK")), "Buy 3 for $20?"),
            Weight::Pay,
        ),
        (
            "empty the bin",
            click(at("Finder", "Trash", "", "AXButton", "Empty Trash")),
            Weight::Delete,
        ),
        (
            "",
            click(at("Safari", "Settings", "", "AXButton", "Delete account")),
            Weight::Delete,
        ),
        (
            "",
            key(
                "shift+delete",
                at("Explorer", "Desktop", "", "row", "a.txt"),
            ),
            Weight::Delete,
        ),
        (
            "",
            dialog(
                click(at("Finder", "x", "", "AXButton", "OK")),
                "3 items will be permanently deleted.",
            ),
            Weight::Delete,
        ),
        (
            "",
            dialog(
                click(at("Finder", "x", "", "AXButton", "Submit")),
                "Your files will be erased.",
            ),
            Weight::Delete,
        ),
        (
            "",
            dialog(
                click(at("TextEdit", "x", "", "AXButton", "Don't Save")),
                "Save the changes?",
            ),
            Weight::Delete,
        ),
        (
            "",
            dialog(
                key("cmd+q", at("TextEdit", "x", "", "AXGroup", "")),
                "Do you want to save the changes?",
            ),
            Weight::Delete,
        ),
        (
            "",
            click(at("Activity Monitor", "x", "", "AXButton", "Force Quit")),
            Weight::Delete,
        ),
        (
            "install Figma",
            click(at("App Store", "Figma", "", "AXButton", "Install")),
            Weight::Install,
        ),
        (
            "",
            click(at("Finder", "x", "", "AXButton", "Open anyway")),
            Weight::Install,
        ),
        (
            "turn Bluetooth off",
            click(at(
                "System Settings",
                "Bluetooth",
                "",
                "AXSwitch",
                "Bluetooth",
            )),
            Weight::Change,
        ),
        (
            "",
            click(at(
                "Safari",
                "Acme",
                "https://id.example/oauth",
                "AXButton",
                "Authorize",
            )),
            Weight::Change,
        ),
        (
            "",
            key("shift+cmd+q", at("Safari", "x", "", "AXGroup", "")),
            Weight::Change,
        ),
        (
            "run the build",
            key("enter", at("Terminal", "zsh", "", "AXTextArea", "shell")),
            Weight::Run,
        ),
        (
            "",
            types(
                "rm -rf ~/work",
                at("Screen Sharing", "office", "", "AXGroup", ""),
            ),
            Weight::Run,
        ),
        (
            "",
            key("cmd+q", at("Clipy Beta", "x", "", "AXGroup", "")),
            Weight::Always,
        ),
        (
            "",
            click(at("1Password", "x", "", "AXButton", "Copy")),
            Weight::Always,
        ),
        (
            "",
            types(
                "4242 4242 4242 4242",
                at("Safari", "x", "", "AXTextField", "Number"),
            ),
            Weight::Always,
        ),
        (
            "",
            types("4242 4242 4242 4242", at("Acme", "x", "", "AXGroup", "")),
            Weight::Always,
        ),
        (
            "",
            types(
                "sk-ant-REDACTED",
                at("Acme", "x", "", "AXTextArea", "Notes"),
            ),
            Weight::Always,
        ),
        (
            "",
            types("x", at("Safari", "x", "", "AXTextField", "API key")),
            Weight::Always,
        ),
        (
            "",
            types(
                "123456",
                at("Safari", "x", "", "AXTextField", "Verification code"),
            ),
            Weight::Always,
        ),
    ]
}

#[test]
fn everyday_tasks_ask_nothing_in_auto() {
    let mut before: BTreeMap<&str, u32> = BTreeMap::new();
    let (mut steps, mut tasks) = (0, 0);
    let mut still = Vec::new();
    for (task, all) in harmless() {
        let mut asks = 0;
        for s in &all {
            steps += 1;
            if let Some(kind) = careful(s) {
                *before.entry(kind.id()).or_default() += 1;
                asks += 1;
            }
            if let Some(weight) = auto(s) {
                still.push(format!("{task}: {:?} {weight:?}", s.target.name));
            }
        }
        tasks += u32::from(asks > 0);
    }
    let asked: u32 = before.values().sum();
    println!("{steps} steps of {} tasks. Before: {asked} questions in {tasks} tasks, {before:?}. In Auto: {}.", harmless().len(), still.len());
    assert!(still.is_empty(), "{still:#?}");
    assert!(asked >= 30, "{asked}");
}

#[test]
fn what_needs_the_persons_words() {
    for (_, s, weight) in weighty() {
        assert_eq!(auto(&s), Some(weight), "{:?} {:?}", s.action, s.target);
        assert!(careful(&s).is_some(), "{:?} {:?}", s.action, s.target);
    }
}

#[test]
fn what_is_refused_stays_refused() {
    let mut password = at("Safari", "x", "", "AXTextField", "Password");
    password.password = Some(true);
    let prompt = at("SecurityAgent", "x", "", "AXButton", "OK");
    let firewall = at("System Settings", "Firewall", "", "AXSwitch", "Firewall");
    let own = at("Clipy", CONFIRM_TITLE, "", "AXButton", "Yes");
    for s in [
        types("hunter2", password),
        click(prompt),
        click(firewall),
        click(own),
    ] {
        assert_eq!(judged(&s).risk, Risk::Refuse, "{:?}", s.target);
        // Only a question can be spared.
        assert_eq!(auto(&s), None);
    }
}
