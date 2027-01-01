//! Logins a person saved for their test scripts: "Sign in as admin".
//!
//! The run is given names. What a password is comes out of the store at the
//! moment it is typed, goes to the driver and nowhere else: no command, no
//! prompt, no event, no log and no saved script ever holds it. A login belongs
//! to one site or one app, and is typed only while the window is there, by the
//! address the browser gives and not by what the page says about itself.

use std::fmt;
use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::folder::one_line;
use crate::look::{Element, Look};
use crate::safety;

/// A password. It cannot be printed.
#[derive(Clone, PartialEq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Secret {
        Secret(text.into())
    }

    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    /// As it is, and as a look at a window writes it, on one line and with
    /// single spaces.
    pub(crate) fn forms(&self) -> Vec<String> {
        let flat = one_line(&self.0, usize::MAX);
        let mut forms = vec![self.0.clone(), flat];
        forms.dedup();
        forms.retain(|f| !f.is_empty());
        forms
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<hidden>")
    }
}

/// A password that was typed in this run, which no window may show.
#[derive(Clone, Debug)]
pub(crate) struct Watched {
    pub secret: Secret,
    pub shown: Shown,
}

/// Where a password that stands in a window counts as shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shown {
    Anywhere,
    /// Anywhere, but not as a part of a longer word or number: it is short.
    Word,
    /// As all that a field holds: the script itself says it ("wrong"), or the
    /// page had that word before it was typed ("Forgot password?").
    Field,
}

/// Where the beginning of a secret stands at the end of a text that was cut.
pub(crate) fn begun_in(text: &str, secret: &str) -> Option<usize> {
    let rest = text.strip_suffix('\u{2026}')?.trim_end();
    let ends = secret.char_indices().map(|(at, _)| at).skip(3);
    let begun = ends.filter(|at| rest.ends_with(&secret[..*at])).last()?;
    Some(rest.len() - begun)
}

/// Where this stands in a text, by its first and last byte. `alone`: with no
/// letter or digit on either side.
pub(crate) fn places_of(text: &str, secret: &str, alone: bool) -> Vec<(usize, usize)> {
    if secret.is_empty() {
        return Vec::new();
    }
    let free = |c: Option<char>| !alone || !c.is_some_and(char::is_alphanumeric);
    text.match_indices(secret)
        .map(|(at, _)| (at, at + secret.len()))
        .filter(|&(from, to)| {
            free(text[..from].chars().next_back()) && free(text[to..].chars().next())
        })
        .collect()
}

/// A saved login, without its password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    /// What a script calls it.
    pub name: String,
    /// Where it may be typed, as [`login_place`] writes it.
    pub place: String,
    pub username: String,
}

/// Where the logins are kept.
pub trait LoginStore: Send + Sync {
    fn logins(&self) -> Vec<Login>;
    /// None: there is none, or the system does not give it out.
    fn password(&self, login: &Login) -> Option<Secret>;
}

#[derive(Clone)]
pub struct Logins(pub Arc<dyn LoginStore>);

impl fmt::Debug for Logins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Logins")
    }
}

macro_rules! patterns {
    ($($name:ident = $re:expr;)*) => {
        $(static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($re).expect("a constant pattern"));)*
    };
}

patterns! {
    // An app that shows any site. Without an address nobody knows which.
    BROWSER = r"(?i)\b(?:safari|chrome|chromium|firefox|edge|brave|opera|vivaldi|arc|dia|orion|duckduckgo|tor browser|zen|librewolf|waterfox|epiphany|gnome web|konqueror|falkon|browser|navigator)\b";
    // A password field for something else than signing in.
    OTHER_PASSWORD = r"(?i)\b(?:new|confirm|confirmation|repeat|retype|re-?enter|again|current|old|previous|change|reset|recovery|master|pin|passcode|code|otp|2fa|token|card|cvv|cvc|security|secret|key|nueva|nuevo|confirmar|repetir|nova|novo)\b|नया|दोबारा|新|确认|確認|再";
    USER = r"(?i)\b(?:user|username|user name|user id|email|e-?mail|email address|login|log-?in|account|phone|mobile|member|usuario|usuário|correo|cuenta|conta)\b|यूज़र|उपयोगकर्ता|ईमेल|用户|帐号|账号|邮箱|ユーザー|メール|アカウント";
    SUBMIT = r"(?i)^(?:log ?in|log ?on|sign ?in|continue|next|submit|go|enter|iniciar sesión|entrar|acceder|ingresar|siguiente|continuar|fazer login|avançar|próximo|लॉग ?इन(?: करें)?|साइन ?इन(?: करें)?|आगे(?: बढ़ें)?|जारी रखें|登录|登入|下一步|继续|ログイン|サインイン|次へ|続ける)$";
    // What came up after a sign-in says less. "reCAPTCHA" is a badge.
    HUMAN = r"(?i)\bcaptcha\b|not a (?:ro)?bot|(?:are you|you(?:'|’)?re|you are|if you(?:'|’)?re) (?:a )?human|human verification|unusual (?:traffic|activity|sign-?in)|suspicious activity|security (?:check|challenge)|complete the puzzle";
    // One that waits for an answer. "Protected by reCAPTCHA" does not.
    ASKS_HUMAN = r"(?i)not a (?:ro)?bot|are you (?:a )?human|(?:verify|confirm|prove|check|checking|sure)(?:ing)?\b.{0,30}\bhuman|human verification|complete the (?:puzzle|captcha|security)|(?:solve|enter|type) the (?:captcha|characters)|unusual (?:traffic|activity) (?:from|detected)|(?:detected|noticed|due to) (?:some )?unusual (?:traffic|activity)";
    IS_LOCKED = r"(?i)\b(?:account|user|profile|login)\b.{0,40}\b(?:has been|is|was|got)\b.{0,20}\b(?:locked|blocked|suspended|disabled|deactivated)\b|\bare locked out\b";
    TOO_MANY = r"(?i)too many (?:\w+ )?(?:attempts|tries|requests|logins|sign-?ins)|try again (?:later|in (?:a|\d+))|temporarily (?:locked|blocked|disabled)|rate limit";
    LOCKED = r"(?i)\b(?:account|user|profile|login)\b.{0,40}\b(?:locked|blocked|suspended|disabled|deactivated)\b|\blocked out\b";
    CODE = r"(?i)\b(?:verification|authentication|security|one-?time|sms|6-?digit|two-?factor|2fa|otp)\b.{0,20}\bcode\b|\bcode\b.{0,30}\b(?:sent|texted|emailed)\b|\b(?:two-?factor|2-?step) (?:authentication|verification)\b";
}

fn is_local(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.ends_with(".localhost")
}

/// "Acme.app" and "acme.EXE" without the ending.
fn file_of_app(name: &str) -> Option<&str> {
    let at = name.len().checked_sub(4).filter(|at| *at > 0)?;
    let end = name.get(at..)?;
    let is = end.eq_ignore_ascii_case(".app") || end.eq_ignore_ascii_case(".exe");
    is.then(|| &name[..at])
}

/// "shop.example.com/login" as "https://shop.example.com". An app keeps its
/// name. None: this can be neither, or it is a browser, which is every site.
pub fn login_place(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 300 || text.contains(char::is_control) {
        return None;
    }
    let low = text.to_lowercase();
    let first = low.split(['/', '?', '#']).next().unwrap_or("");
    let name = first.split(':').next().unwrap_or("");
    // "Acme.app" is an app, "acme.vercel.app" and "acme.app/login" are sites.
    let site = name.ends_with(".app") && (name.matches('.').count() > 1 || first != low);
    let is_app = file_of_app(name).is_some() && !site;
    let web = low.contains("://")
        || is_local(name)
        || low.starts_with("[::1]")
        || (name.contains('.') && !is_app && !name.contains(' '));
    if !web {
        // "Acme.app" is the app Acme.
        let app = file_of_app(text).unwrap_or(text).trim();
        return (!app.is_empty() && !BROWSER.is_match(app)).then(|| app.to_string());
    }
    let address = match low.contains("://") {
        true => text.to_string(),
        false if is_local(name) || low.starts_with("[::1]") => format!("http://{text}"),
        false => format!("https://{text}"),
    };
    let url = reqwest::Url::parse(&address).ok()?;
    let host = url.host_str()?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() {
        return None;
    }
    let host = host.strip_prefix("www.").unwrap_or(host);
    let port = url.port().map_or(String::new(), |p| format!(":{p}"));
    Some(format!("{}://{host}{port}", url.scheme()))
}

/// May a login for `place` be typed into this window? Err says where it is.
pub(crate) fn is_at(place: &str, look: &Look) -> Result<(), String> {
    let app = look.window.app.as_str();
    let page = look
        .url
        .as_deref()
        .and_then(|u| reqwest::Url::parse(u).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https"));
    let Some(want) = reqwest::Url::parse(place)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
    else {
        // An app, by the name of its file where the system says it.
        let own = look.window.program.as_deref().unwrap_or(app);
        let is = |name: &str| {
            let name = name.trim();
            file_of_app(name)
                .unwrap_or(name)
                .eq_ignore_ascii_case(place)
        };
        let here = page.is_none() && !BROWSER.is_match(app) && !BROWSER.is_match(own);
        return match here && is(own) {
            true => Ok(()),
            false => Err(format!("this is {app}")),
        };
    };
    let Some(page) = page else {
        return Err("the browser does not say which site this is".into());
    };
    let host = |u: &reqwest::Url| {
        let host = u.host_str().unwrap_or("").to_lowercase();
        host.strip_prefix("www.").unwrap_or(&host).to_string()
    };
    let there = host(&page);
    // Sent in the clear only where the person saved it for that, and at home.
    let safe = page.scheme() == "https" || want.scheme() == "http" || is_local(&there);
    let ports = match (want.port(), page.port()) {
        (None, None) => true,
        (a, b) => a == b,
    };
    if there == host(&want) && ports && safe {
        return Ok(());
    }
    let scheme = match safe {
        true => "",
        false => "http://",
    };
    let port = page.port().map_or(String::new(), |p| format!(":{p}"));
    Err(format!("this is {scheme}{there}{port}"))
}

/// Where to sign in, in a window.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Form {
    pub user: Option<u32>,
    pub password: Option<u32>,
}

/// Is this a field that hides what is typed, on the page itself and not in a
/// page inside it, and is it for signing in?
pub(crate) fn takes_password(look: &Look, e: &Element) -> Result<(), &'static str> {
    if e.pages > 1 {
        return Err("Its password field belongs to another page inside this one.");
    }
    if look.url.is_some() && e.pages == 0 {
        return Err("Its password field is not on the page.");
    }
    if !e.password {
        return Err("Its password field would show the password.");
    }
    let names = std::iter::once(&e.name).chain(&e.alt);
    if names
        .into_iter()
        .any(|n| OTHER_PASSWORD.is_match(&safety::normalize(n)))
    {
        return Err("Its password field asks for something else than a sign-in.");
    }
    Ok(())
}

/// The form to sign in with. Err: there is one that may not be filled in.
pub(crate) fn form(look: &Look) -> Result<Form, &'static str> {
    if look.cut {
        return Err("The window could not be read to its end.");
    }
    let usable = |e: &&Element| e.enabled && e.frame.is_none_or(|f| f.w > 1.0 && f.h > 1.0);
    let secret: Vec<&Element> = look
        .elements
        .iter()
        .filter(usable)
        .filter(|e| look.is_password(e))
        .collect();
    let password = match secret.as_slice() {
        [] => None,
        [one] => Some(*one),
        _ => return Err("It asks for more than one password, as a sign-up does."),
    };
    if let Some(e) = password {
        takes_password(look, e)?;
    }
    let on_page = |e: &&Element| match look.url.is_some() {
        true => e.pages == 1,
        false => e.pages <= 1,
    };
    let fields = look
        .elements
        .iter()
        .take_while(|e| password.is_none_or(|p| p.mark != e.mark))
        .filter(usable)
        .filter(on_page)
        .filter(|e| safety::takes_text(Some(&e.role)) && !look.is_password(e))
        .filter(|e| !safety::is_search_box(&look.target(Some(e))));
    let fields: Vec<&Element> = fields.collect();
    let says_user = |e: &&&Element| {
        let mut names = std::iter::once(&e.name).chain(&e.alt);
        names.any(|n| USER.is_match(&safety::normalize(n)))
    };
    let user = fields.iter().rev().find(says_user).copied();
    // Without a name, the field in front of the password is the one.
    let user = user.or_else(|| fields.last().copied().filter(|_| password.is_some()));
    Ok(Form {
        user: user.map(|e| e.mark),
        password: password.map(|e| e.mark),
    })
}

/// The button that sends the form: the first one after the field that says so.
pub(crate) fn submit(look: &Look, field: u32) -> Option<u32> {
    let at = look.elements.iter().position(|e| e.mark == field)?;
    let pages = look.elements[at].pages;
    look.elements[at..]
        .iter()
        .find(|e| {
            let role = e.role.to_lowercase();
            e.enabled
                && e.pages == pages
                && role.contains("button")
                && !role.contains("radio")
                && !role.contains("toggle")
                && SUBMIT.is_match(safety::normalize(&e.name).trim())
        })
        .map(|e| e.mark)
}

/// What a site says that ends all signing in, or only this one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Says {
    Human,
    TooMany,
    Locked,
    Code,
}

impl Says {
    pub(crate) fn why(self) -> &'static str {
        match self {
            Says::Human => "The site checks that a person is there.",
            Says::TooMany => "The site takes no more sign-ins for now.",
            Says::Locked => "The site locked this login.",
            Says::Code => "The site asks for a code that only you have.",
        }
    }
}

/// Is one of these new since `before`? A sign-in page can always say
/// "Account locked? Get help".
pub(crate) fn says(look: &Look, before: &Look) -> Option<Says> {
    let there = |look: &Look, re: &Regex| look.words().any(|w| re.is_match(w));
    [
        (Says::Human, &*HUMAN),
        (Says::TooMany, &*TOO_MANY),
        (Says::Locked, &*LOCKED),
        (Says::Code, &*CODE),
    ]
    .into_iter()
    .find(|(_, re)| there(look, re) && !there(before, re))
    .map(|(says, _)| says)
}

/// What stands in the window already that ends all signing in, before
/// anything is typed. `locked`: a lock counts too.
pub(crate) fn in_the_way(look: &Look, locked: bool) -> Option<Says> {
    let there = |re: &Regex| look.words().any(|w| re.is_match(w));
    match () {
        () if there(&ASKS_HUMAN) => Some(Says::Human),
        () if there(&TOO_MANY) => Some(Says::TooMany),
        () if locked && there(&IS_LOCKED) => Some(Says::Locked),
        () => None,
    }
}

/// Is this what a step expects, so that seeing it is no reason to stop?
pub(crate) fn is_expected(says: Says, expect: &str) -> bool {
    match says {
        Says::Locked => LOCKED.is_match(expect) || expect.to_lowercase().contains("locked"),
        Says::Code => CODE.is_match(expect),
        // A site that has enough of it is not tried again, whatever the script
        // says.
        Says::Human | Says::TooMany => false,
    }
}
