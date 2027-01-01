//! "Sign in as admin" in a test script, with a login the person saved, or
//! with a made-up one that stands in the script.
//!
//! No model takes part in it. A password is asked for from the store right
//! before it is typed, and only once the window is known to be the login's own
//! site or app. The command that types it holds a word in its place, and only
//! the call to the driver has the real text ([`Run::real`]). It is typed once:
//! a page that asks for it again does not get it again.

use super::*;
use crate::logins::{self, Form, Login, Says, Secret, Shown, Watched};
use crate::run::script::{Active, Came};
use crate::script::{self, ScriptStep, SignIn};

/// Of a whole run. More is not a test of a sign-in any more.
const MAX_SIGN_INS: u32 = 20;
/// Between two of them.
const PACE: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// How long a page that shows only the username is waited for.
const PASSWORD_COMES_UP: Duration = Duration::from_millis(1500);
/// A page can show something else for a moment before it shows what came of it.
const SAYS_SOMETHING: Duration = Duration::from_millis(1500);

/// The text of a login that is typed now.
pub(super) struct Filling {
    mark: u32,
    text: Secret,
    /// Where it may go.
    places: Vec<String>,
    /// How a password goes in. None: it is the username.
    password: Option<Entry>,
}

#[derive(Clone, Copy, PartialEq)]
enum Entry {
    /// A form to sign in with, and nothing else.
    SignIn,
    /// The field that a step of the script names. A sign-up can be a test too.
    Field,
}

/// What the sign-ins of a run came to.
#[derive(Default)]
pub(super) struct SignIns {
    count: u32,
    last: Option<Instant>,
    /// Why there are no more.
    over: Option<&'static str>,
    /// Usernames, each with its site, that the site said are locked, as the script expected.
    locked: Vec<String>,
    /// The script speaks of a locked login, so one is no surprise.
    expects_lock: bool,
    /// None: nothing was signed in to, or it was signed out of.
    pub worked: Option<bool>,
    /// A saved login was used.
    pub saved: bool,
}

impl SignIns {
    fn is_over(&self) -> Option<String> {
        let most = || format!("A run signs in {MAX_SIGN_INS} times at most.");
        let over = self.over.map(str::to_string);
        over.or_else(|| (self.count >= MAX_SIGN_INS).then(most))
    }

    /// Not faster than a person would.
    async fn pace(&mut self) {
        if let Some(last) = self.last {
            tokio::time::sleep(PACE.saturating_sub(last.elapsed())).await;
        }
        self.last = Some(Instant::now());
    }
}

/// One that can be used for a step.
struct Known {
    username: String,
    /// None: it is in the store.
    password: Option<Secret>,
    places: Vec<String>,
    login: Option<Login>,
}

/// Is this window one of these places? Err says what it is.
fn at_one(places: &[String], look: &Look) -> Result<(), String> {
    let mut why = "the script names no site for it".to_string();
    for place in places {
        match logins::is_at(place, look) {
            Ok(()) => return Ok(()),
            Err(other) => why = other,
        }
    }
    Err(why)
}

impl Run {
    /// The command as the driver gets it. Only here a login's text is in it.
    pub(super) fn real(&self, command: &Command) -> Command {
        match (command, &self.filling) {
            (Command::Type { element, .. }, Some(filling)) => Command::Type {
                element: *element,
                text: filling.text.text().to_string(),
            },
            _ => command.clone(),
        }
    }

    /// Right before it is typed: is this still the field, on the page the
    /// login is for?
    pub(super) fn may_fill(&mut self, look: &Look, field: Option<&Element>) -> Result<(), String> {
        let Some(filling) = &self.filling else {
            return Ok(());
        };
        let field = field.filter(|e| e.mark == filling.mark);
        let field = field.ok_or("The field is not there any more.")?;
        at_one(&filling.places, look).map_err(|why| format!("It was not typed: {why}."))?;
        if let Some(says) = self.in_the_way(look).filter(|_| filling.password.is_some()) {
            // It can be gone at the next look, and still ends all of them.
            self.sign_ins.over.get_or_insert(says.why());
            return Err(says.why().into());
        }
        if safety::is_protected(&look.target(Some(field))) {
            return Err("Only you can sign in here.".into());
        }
        // The whole form once more: a second password field that came up since
        // makes it one to sign up with.
        let changed = || "The page changed while it signed in.".to_string();
        match filling.password {
            Some(Entry::Field) => logins::takes_password(look, field)?,
            Some(Entry::SignIn) if logins::form(look)?.password != Some(field.mark) => {
                return Err(changed());
            }
            None if logins::form(look)?.user != Some(field.mark) => return Err(changed()),
            _ => {}
        }
        Ok(())
    }

    fn in_the_way(&self, look: &Look) -> Option<Says> {
        logins::in_the_way(look, !self.sign_ins.expects_lock)
    }

    /// Without what must not be read anywhere.
    pub(super) fn without_secrets(&self, text: &str) -> String {
        let mut text = text.to_string();
        for watched in &self.desk.watched {
            for secret in watched.secret.forms() {
                text = text.replace(&secret, crate::look::HIDDEN);
            }
        }
        text
    }

    /// Types a login's text into a field. Err(why): it did not go in.
    async fn fill(
        &mut self,
        mark: u32,
        text: Secret,
        places: &[String],
        password: Option<Entry>,
        look: &Look,
    ) -> Result<Result<(), String>, End> {
        let what = match password {
            Some(_) => "the password",
            None => "the username",
        };
        let command = Command::Type {
            element: Some(mark),
            text: what.into(),
        };
        self.filling = Some(Filling {
            mark,
            text,
            places: places.to_vec(),
            password,
        });
        let landed = self.landed;
        let done = self.act(&command, look).await;
        self.filling = None;
        done?;
        if self.landed > landed {
            // Nothing is kept of how it was done: the login is all it takes.
            self.taken.cannot(Unsaveable::Other);
            return Ok(Ok(()));
        }
        let why = self.notes.pop().unwrap_or_default();
        let why = why.split_once(": ").map_or(why.as_str(), |(_, why)| why);
        Ok(Err(match why.is_empty() {
            true => format!("It could not type {what}."),
            false => why.to_string(),
        }))
    }

    /// The sites and the app that the script itself names. A password that
    /// stands in it goes nowhere else.
    fn places_in(&self, script: &str, look: &Look) -> Vec<String> {
        let sites = orders::sites(script);
        let mut places: Vec<String> = sites
            .iter()
            .filter_map(|site| logins::login_place(site))
            .collect();
        let app = look.window.app.trim();
        let words = |s: &str| {
            let low = safety::normalize(s);
            let words = low.split(|c: char| !c.is_alphanumeric());
            let words: Vec<&str> = words.filter(|w| !w.is_empty()).collect();
            format!(" {} ", words.join(" "))
        };
        if !app.is_empty() && words(script).contains(&words(app)) {
            places.extend(logins::login_place(app));
        }
        places
    }

    /// `Type "wrong" into Password`: a made-up one, on the script's own site.
    /// None: that field is not for it, and the usual rules hold.
    pub(super) async fn made_up_password(
        &mut self,
        script: &str,
        mark: u32,
        text: &str,
        look: &Look,
    ) -> Result<Option<Came>, End> {
        let field = look.find(mark);
        let fits = field.is_some_and(|e| logins::takes_password(look, e).is_ok());
        let places = self.places_in(script, look);
        if !fits || at_one(&places, look).is_err() {
            return Ok(None);
        }
        // What came of the one before was left to a step like any other, so
        // this is where it is seen. A script about locked logins expects one.
        self.sign_ins.expects_lock = logins::is_expected(Says::Locked, script);
        if let Some(says) = self.in_the_way(look) {
            self.sign_ins.over.get_or_insert(says.why());
        }
        if let Some(why) = self.sign_ins.is_over() {
            return Ok(Some(Came::needs_person(why)));
        }
        self.sign_ins.pace().await;
        self.sign_ins.count += 1;
        self.watch(text, "", true, look);
        let text = Secret::new(text);
        Ok(Some(
            match self
                .fill(mark, text, &places, Some(Entry::Field), look)
                .await?
            {
                Ok(()) => Came::passed(),
                Err(why) => Came::failed(why, true),
            },
        ))
    }

    fn watch(&mut self, password: &str, username: &str, made_up: bool, look: &Look) {
        if password == username {
            return;
        }
        let low = password.to_lowercase();
        let short = password.chars().count() < 6;
        let mut words = look.words().map(str::to_lowercase);
        let stands_there = words.any(|w| !logins::places_of(&w, &low, short).is_empty());
        self.desk.watched.push(Watched {
            secret: Secret::new(password),
            shown: match short {
                _ if made_up || stands_there => Shown::Field,
                true => Shown::Word,
                false => Shown::Anywhere,
            },
        });
    }

    fn known(&self, script: &str, sign_in: &SignIn, look: &Look) -> Vec<Known> {
        if let Some(password) = &sign_in.password {
            return vec![Known {
                username: sign_in.who.clone(),
                password: Some(Secret::new(password.clone())),
                places: self.places_in(script, look),
                login: None,
            }];
        }
        let store = self.config.logins.as_ref();
        let saved = store.map(|l| l.0.logins()).unwrap_or_default();
        let names = saved.iter().map(|l| l.name.as_str());
        let Some(name) = sign_in.pick(names).map(str::to_string) else {
            return Vec::new();
        };
        saved
            .into_iter()
            .filter(|l| script::same_login(&l.name, &name))
            .map(|l| Known {
                username: l.username.clone(),
                password: None,
                places: vec![l.place.clone()],
                login: Some(l),
            })
            .collect()
    }

    /// Err: the form that is there may not be filled in, or there is none.
    async fn form(&mut self, known: &[Known]) -> Result<Result<(Look, Form, usize), Came>, End> {
        let since = Active::now(self);
        let comes_up = PASSWORD_COMES_UP.min(self.config.limits.find_timeout / 2);
        loop {
            self.hold().await?;
            alive(self.desk.follow().await)?;
            let look = alive(self.desk.look(false).await)?.unwrap_or_else(Look::nothing);
            // Some of these go away by themselves, so it is waited for.
            let stops = self.in_the_way(&look).map(Says::why);
            let found = match (stops, safety::is_protected(&look.target(None))) {
                (Some(why), _) => Err(why),
                (None, true) => Err("Only you can sign in here."),
                (None, false) => logins::form(&look),
            };
            let lost = match &found {
                Err(why) => Came::needs_person(*why),
                Ok(form) => {
                    let here = known.iter().position(|k| at_one(&k.places, &look).is_ok());
                    // Any page can have a field for an email address.
                    let user_first = |user: u32| {
                        form.password.is_none() && logins::submit(&look, user).is_some()
                    };
                    let ready = form.password.is_some()
                        || since.elapsed(self) >= comes_up && form.user.is_some_and(user_first);
                    match here {
                        Some(at) if ready => return Ok(Ok((look, form.clone(), at))),
                        Some(_) => Came::failed("There is no sign-in form here.", true),
                        None => {
                            let first = &known[0];
                            let why = at_one(&first.places, &look).err().unwrap_or_default();
                            Came::needs_person(match &first.login {
                                Some(l) => {
                                    format!("\"{}\" is saved for {}, and {why}.", l.name, l.place)
                                }
                                None => {
                                    format!("A password goes only to the script's own site: {why}.")
                                }
                            })
                        }
                    }
                }
            };
            if since.elapsed(self) >= self.config.limits.find_timeout {
                self.sign_ins.over = self.sign_ins.over.or(stops);
                return Ok(Err(lost));
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        }
    }

    /// None: there is no such login, and the step is one like any other.
    pub(super) async fn sign_in(
        &mut self,
        script: &str,
        step: &ScriptStep,
        sign_in: &SignIn,
    ) -> Result<Option<Came>, End> {
        let nothing = Look::nothing();
        if self.known(script, sign_in, &nothing).is_empty() {
            return Ok(None);
        }
        if let Some(why) = self.sign_ins.is_over() {
            return Ok(Some(Came::needs_person(why)));
        }
        self.sign_ins.pace().await;
        self.sign_ins.expects_lock = logins::is_expected(Says::Locked, script);
        self.sign_ins.worked = None;
        // The app in front counts for a made-up one, so it is read first.
        alive(self.desk.follow().await)?;
        let look = alive(self.desk.look(false).await)?.unwrap_or(nothing);
        let known = self.known(script, sign_in, &look);
        let (look, form, at) = match self.form(&known).await? {
            Ok(found) => found,
            Err(came) => return Ok(Some(came)),
        };
        let one = &known[at];
        // Another site can have somebody of the same name.
        let who = format!("{}\n{}", one.username.to_lowercase(), one.places.join("\n"));
        if self.sign_ins.locked.contains(&who) {
            return Ok(Some(Came::needs_person(Says::Locked.why())));
        }
        let what_stopped = |run: &Run, why: String| {
            if run.refused > 0 || !run.said_no.is_empty() {
                return Came::needs_person(run.what_stopped_it());
            }
            Came::failed(why, true)
        };

        self.sign_ins.saved |= one.login.is_some();
        // The field for a username hides nothing.
        self.typed_openly |= form.user.is_some() && self.made_up.contains(&one.username);
        let mut look = look;
        let mut form = form;
        match form.user {
            Some(user) => {
                let name = Secret::new(one.username.clone());
                let typed = self.fill(user, name, &one.places, None, &look).await?;
                if let Err(why) = typed {
                    return Ok(Some(what_stopped(self, why)));
                }
            }
            // It remembers somebody. Whom, it has to say.
            None if look.shows(&one.username) => {}
            None => {
                let why = "It has no field for the username.";
                return Ok(Some(Came::needs_person(why)));
            }
        }
        if form.password.is_none() {
            let user = form.user.unwrap_or_default();
            if let Err(why) = self.send_form(&look, user).await? {
                return Ok(Some(what_stopped(self, why)));
            }
            let since = Active::now(self);
            loop {
                let next = std::slice::from_ref(one);
                match self.form(next).await? {
                    Ok((now, found, _)) if found.password.is_some() => {
                        (look, form) = (now, found);
                        break;
                    }
                    Err(came) => return Ok(Some(came)),
                    Ok(_) if since.elapsed(self) >= self.config.limits.find_timeout => {
                        let why = "It never asked for the password.";
                        return Ok(Some(Came::failed(why, true)));
                    }
                    Ok(_) => tokio::time::sleep(LOOK_AGAIN).await,
                }
            }
        } else {
            // The username can have changed the page.
            match self.form(std::slice::from_ref(one)).await? {
                Ok((now, found, _)) => (look, form) = (now, found),
                Err(came) => return Ok(Some(came)),
            }
        }
        let Some(field) = form.password else {
            return Ok(Some(Came::failed(
                "The page changed while it signed in.",
                true,
            )));
        };
        let password = match (&one.password, &one.login) {
            (Some(made_up), _) => Some(made_up.clone()),
            (None, Some(login)) => {
                let store = self.config.logins.clone();
                let login = login.clone();
                // The system can ask the person for it, which takes a while.
                let asked =
                    tokio::task::spawn_blocking(move || store.and_then(|s| s.0.password(&login)));
                asked.await.ok().flatten()
            }
            (None, None) => None,
        };
        let Some(password) = password.filter(|p| !p.text().is_empty()) else {
            let why = "This computer did not give out the saved password.";
            return Ok(Some(Came::needs_person(why)));
        };
        self.watch(password.text(), &one.username, one.login.is_none(), &look);
        let typed = self
            .fill(field, password, &one.places, Some(Entry::SignIn), &look)
            .await?;
        if let Err(why) = typed {
            return Ok(Some(what_stopped(self, why)));
        }
        self.sign_ins.count += 1;
        self.sign_ins.last = Some(Instant::now());
        if let Err(why) = self.send_form(&look, field).await? {
            return Ok(Some(what_stopped(self, why)));
        }
        self.what_came(step, &who, &look).await.map(Some)
    }

    /// Presses the form's button, or Return in its field.
    async fn send_form(&mut self, look: &Look, field: u32) -> Result<Result<(), String>, End> {
        let landed = self.landed;
        let now = alive(self.desk.look(false).await)?.unwrap_or_else(|| look.clone());
        let command = match logins::submit(&now, field) {
            Some(element) => Command::Press { element },
            None => Command::Key {
                keys: vec!["enter".into()],
            },
        };
        self.act(&command, &now).await?;
        Ok(match self.landed > landed {
            true => Ok(()),
            false => Err("It could not send the sign-in form.".into()),
        })
    }

    /// Waits for what the site makes of it. What the step expects is looked at
    /// after this, so here it only has to be over.
    async fn what_came(
        &mut self,
        step: &ScriptStep,
        who: &str,
        before: &Look,
    ) -> Result<Came, End> {
        let since = Active::now(self);
        let expect = step.expect.as_deref();
        let words = expect.and_then(script::words);
        let had: Vec<String> = before.words().map(str::to_string).collect();
        let mut gone = 0;
        loop {
            self.hold().await?;
            alive(self.desk.follow().await)?;
            let look = alive(self.desk.look(false).await)?.unwrap_or_else(Look::nothing);
            let still = look.elements.iter().any(|e| look.is_password(e));
            gone = if still || look.window.id == 0 {
                0
            } else {
                gone + 1
            };
            let as_expected = words.as_ref().is_some_and(|w| {
                !w.shown.is_empty()
                    && w.shown.iter().all(|text| look.shows(text))
                    && !w.gone.iter().any(|text| look.shows(text))
            });
            if let Some(says) = logins::says(&look, before) {
                let expected = expect.is_some_and(|e| logins::is_expected(says, e));
                match says {
                    Says::Code => {}
                    // The script is about a login that is locked. The others
                    // go on, and this one is not tried again.
                    Says::Locked if expected => self.sign_ins.locked.push(who.to_string()),
                    _ => self.sign_ins.over = Some(says.why()),
                }
                self.sign_ins.worked = Some(false);
                return Ok(match expected || as_expected {
                    true => Came::passed(),
                    false => Came::needs_person(says.why()),
                });
            }
            // Twice: between two pages there is none either.
            if gone >= 2 || (as_expected && gone >= 1) {
                self.sign_ins.worked = Some(true);
                return Ok(Came::passed());
            }
            let new = look.words().any(|w| !had.iter().any(|h| h == w));
            let answered =
                expect.is_some() && still && new && since.elapsed(self) >= SAYS_SOMETHING;
            let over = since.elapsed(self) >= self.config.limits.find_timeout;
            if as_expected || answered || over {
                self.sign_ins.worked = Some(false);
                return Ok(match expect {
                    Some(_) => Came::passed(),
                    None => Came::failed("The page still asks for the password.", true),
                });
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        }
    }
}
