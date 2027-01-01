//! A test script as people write one: numbered steps, a table with what is
//! expected, "Given, When, Then", or a line for each step. It is taken apart
//! without a model, so the box can say how many steps it has before it runs.
//!
//! What cannot be read as steps is a task like any other.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::folder::one_line;
use crate::logins::places_of;
use crate::look::HIDDEN;
use crate::saved::SavedStep;

pub const MAX_SCRIPT_STEPS: usize = 100;
const MAX_STEP: usize = 1_000;
const MAX_NOTES: usize = 4_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// What stands before the first step: the site, who to sign in as.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    pub steps: Vec<ScriptStep>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptStep {
    /// What to do. Empty: only a look.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub step: String,
    /// What has to be so after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
    /// How it was done when it last passed, to do it without a model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) recipe: Option<Vec<SavedStep>>,
}

impl ScriptStep {
    /// The step in one line, for a list. A password in it is not shown.
    pub fn label(&self) -> String {
        match (&self.expect, self.step.is_empty()) {
            (Some(expect), true) => format!("Check: {expect}"),
            _ => masked(&self.step),
        }
    }
}

impl Script {
    /// Does a password stand in it? Made-up ones may, and then they are kept
    /// with it for anybody who reads the file.
    pub fn has_password(&self) -> bool {
        let shows = |text: &str| masked(text) != text;
        shows(&self.notes) || self.steps.iter().any(|s| shows(&s.step))
    }

    /// The first one it signs in as that none of these saved logins is.
    pub fn unknown_login(&self, names: &[String]) -> Option<String> {
        let names = names.iter().map(String::as_str);
        let sign_ins = self.steps.iter().filter_map(|s| sign_in(&s.step));
        sign_ins
            .filter(|s| s.password.is_none())
            .find(|s| s.pick(names.clone()).is_none())
            .map(|s| s.who)
    }

    /// As the model gets it. It is the person's own text, without passwords.
    pub(crate) fn text(&self) -> String {
        let secrets = self.secrets();
        let mut text = String::new();
        for part in [&self.title, &self.notes] {
            if !part.is_empty() {
                text += &format!("{}\n", masked(part));
            }
        }
        for (i, step) in self.steps.iter().enumerate() {
            text += &format!("{}. {}", i + 1, step.label());
            if let Some(expect) = step.expect.as_ref().filter(|_| !step.step.is_empty()) {
                text += &format!(" Expected: {expect}");
            }
            text.push('\n');
        }
        hide(text.trim_end(), &secrets)
    }

    /// The same for the same steps, whatever it is called and however it was
    /// done. No password goes into it.
    pub fn mark(&self) -> String {
        let secrets = self.secrets();
        let mut hash = Sha256::new();
        for step in &self.steps {
            for part in [&step.step, step.expect.as_ref().unwrap_or(&String::new())] {
                hash.update(hide(&masked(part), &secrets));
                hash.update([0]);
            }
        }
        let hash = hash.finalize();
        hash.iter().take(12).map(|b| format!("{b:02x}")).collect()
    }

    /// A text about it, like its name, without the passwords that stand in it.
    pub fn without_passwords(&self, text: &str) -> String {
        hide(&masked(text), &self.secrets())
    }

    /// The passwords that stand in it. A step can expect one to be shown.
    pub(crate) fn secrets(&self) -> Vec<String> {
        let texts = std::iter::once(&self.notes).chain(self.steps.iter().map(|s| &s.step));
        let mut secrets: Vec<String> = texts.flat_map(|text| passwords_in(text)).collect();
        // "Wrong password: error shown" is a title, and "error" no password.
        let own = passwords_in(&self.title).into_iter();
        secrets.extend(own.filter(|s| s.chars().any(|c| !c.is_alphabetic())));
        // One can be a part of another.
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        secrets.dedup();
        secrets
    }

    fn note(&mut self, more: &str) {
        let both = format!("{}\n{more}", self.notes);
        self.notes = both.trim().chars().take(MAX_NOTES).collect();
    }

    /// The sites of its "Test site:" lines. Free words beside them can take
    /// that back ("this one is live"), so then the model reads all of it, as
    /// it does for a task.
    pub(crate) fn test_sites(&self) -> Vec<String> {
        // Its title and its steps can say so as well.
        let steps = self.steps.iter().map(|s| s.step.as_str());
        let mut all = steps.chain([self.title.as_str(), self.notes.as_str()]);
        if !self.title.is_ascii() || all.any(|text| TAKES_BACK.is_match(text)) {
            return Vec::new();
        }
        let lines = self.notes.lines().filter(|l| !l.trim().is_empty());
        let mut sites = Vec::new();
        for line in lines {
            match TEST_SITE.captures(line) {
                Some(_) => sites.extend(crate::orders::test_sites(line)),
                None if WHO.is_match(line) => {}
                None => return Vec::new(),
            }
        }
        sites
    }

    /// Could a file of anybody hold this?
    pub(crate) fn is_sound(&self) -> bool {
        let fits = |s: &str, most: usize| s.chars().count() <= most;
        (1..=MAX_SCRIPT_STEPS).contains(&self.steps.len())
            && fits(&self.title, MAX_STEP)
            && fits(&self.notes, MAX_NOTES)
            && self.steps.iter().all(|s| {
                fits(&s.step, MAX_STEP)
                    && s.expect
                        .as_deref()
                        .is_none_or(|e| !e.is_empty() && fits(e, MAX_STEP))
                    && !(s.step.is_empty() && s.expect.is_none())
                    && s.recipe.as_ref().is_none_or(|r| crate::saved::is_recipe(r))
            })
    }
}

macro_rules! patterns {
    ($($name:ident = $re:expr;)*) => {
        $(static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($re).expect("a constant pattern"));)*
    };
}

patterns! {
    // "1.", "2)", "Step 3:", "- [ ]", "•", "TC-04:". The number is in 1 or 2.
    MARK = r"(?i)^\s*(?:(?:step|paso|passo|schritt|étape|चरण|步骤|ステップ)\s*([0-9]{1,3})\s*[.):：\-]?\s*|([0-9]{1,3})(?:[.)、:：]|\s+-)\s*|[-*•◦–]\s+(?:\[[ xX]?\]\s*)?|\[[ xX]?\]\s*)";
    // The numbers of a script that lost its line breaks.
    INLINE = r"(?:^|\s)([0-9]{1,3})[.)]\s+";
    TITLE = r"(?i)^\s*(?:#{1,6}\s+|(?:test case|test|scenario|script|title|name|feature|scenario outline|caso de prueba|caso de teste)\s*(?:[0-9]+)?\s*[:：]\s*)(.+)$";
    // The line that is there to say it, with nothing else on it.
    TEST_SITE = r"(?i)^\s*(?:test|testing|staging|sandbox|demo|qa|dev) ?(?:site|url|environment|server)\s*[:：]\s*(\S+)\s*$";
    // Words that can take it back. The model reads what they mean.
    TAKES_BACK = r"(?i)\b(?:ask(?:s|ed|ing)?|live|prod|production|real|permission|approv\w+|careful\w*|do not|don't|never|unless|only (?:if|after|when)|before (?:you |it |we )?(?:pay|buy|order|send|delet|submit|publish)\w*)\b";
    // These say nothing about the site.
    WHO = r"(?i)^\s*(?:app|browser|user|username|email|login|password|usuario|usuário)\s*[:：]\s*\S+\s*$";
    // "Test site: x.com", "Username: ada". What a script starts with.
    SETTING = r"(?i)^\s*(?:test site|site|url|website|app|browser|environment|precondition|preconditions|user|username|email|login|password|note|notes|data|given that|sitio|usuario|site de teste|usuário)\s*[:：]";
    GHERKIN = r"(?i)^\s*(given|when|then|and|but|dado que|dado|cuando|entonces|quando|então|y|e)\s+(.+)$";
    GHERKIN_HEAD = r"^\s*(?:[@#]|[\p{L}\s]{1,40}[:：])";
    EXPECTED = r"(?i)^\s*(?:expected(?: results?| outcome| behaviou?r)?|expect|result|assert|resultado(?: esperado)?|esperado|अपेक्षित(?: परिणाम)?|期待(?:される)?結果|期待値|预期结果|预期)\s*[:：\-]\s*(.*)$";
    EXPECTED_WITHIN = r"(?i)[\s.;,(]+(?:expected(?: results?| outcome| behaviou?r)?|resultado esperado|esperado|अपेक्षित(?: परिणाम)?|期待(?:される)?結果|预期结果|预期)\s*[:：\-]\s*(.+?)\)?$";
    ARROW = r"\s(?:=>|->|→|⇒)\s*(.+)$";
    // The right side of an arrow that says how it is, not where a menu leads.
    SAYS_HOW = r#"(?i)\b(?:is|are|isn't|not|shows?|shown|see|appears?|displayed|visible|should|error|message|redirect\w*|loads?|opens|succeeds?|fails?|works?|logged)\b|["“]"#;
    // A step that only looks. "Check the box" does something.
    LOOKS = r"(?i)^(?:(?:verify|check|confirm|ensure|validate|assert|make sure|be sure)(?: (?:that|if|whether))|(?:verify|ensure|assert|make sure|validate)|you should (?:now )?see|(?:i|the user) should (?:now )?see|expect(?: to see)?|verifica(?: que)?|comprueba que|asegúrate de que|verifique(?: se)?|confira se|जाँचें कि|सुनिश्चित करें कि)\s+(.+)$";
    SHOULD = r"(?i)^(?:the |an? |there |it ).*\bshould(?:n't| not)?\b.+$";
    STARTS = r"(?i)^(?:(?:and )?(?:then|next|finally|after that),? )?(?:please )?(?:open|go|navigate|visit|launch|start|click|press|tap|hit|type|enter|fill|write|select|choose|pick|check|uncheck|tick|untick|verify|make sure|ensure|confirm|log ?in|log ?out|sign ?in|sign ?up|sign ?out|search|scroll|wait|close|add|remove|delete|submit|hover|upload|drag|switch|turn|set|change|reload|refresh|create|save|copy|paste|expect|you should|the |abre|abrir|haz|pulsa|escribe|ve a|selecciona|verifica|acesse|abra|clique|digite|selecione|verifique|खोलें|खोलो|दबाएँ|टाइप|जाँचें|打开|点击|输入|检查|验证|開く|クリック|入力|確認)";
    HEAD_STEP = r"(?i)^(?:test )?(?:steps?|actions?|step description|description|test steps?|what to do|pasos?|acción|passos?|ação|步骤|操作|手順)$";
    HEAD_EXPECT = r"(?i)^(?:expected|expected (?:results?|outcome|behaviou?r)|should|resultado esperado|esperado|预期结果|预期|期待結果|期待値)$";
    HEAD_DATA = r"(?i)^(?:test )?(?:data|inputs?|values?|datos|dados)$";
    RULE = r"^[\s|:\-+=]+$";
    // The step that a list of logins is for.
    EACH = r"(?i)\b(?:log|sign)[ -]?in\b.*(?:\b(?:each|every|the next)\b.*\b(?:logins?|accounts?|users?|of them|one)\b|[{<\[]\s*(?:login|account|user)\s*[}>\]])|\bcada (?:login|cuenta|usuario|conta|usuário)\b|हर (?:लॉगिन|यूज़र)|每个(?:账号|用户)|(?:各|それぞれの)(?:ログイン|アカウント|ユーザー)";
    QUOTED = r#""([^"]+)"|“([^”]+)”|„([^“”]+)[“”]|«\s*([^»]+?)\s*»|「([^」]+)」|『([^』]+)』|(?:^|[\s(])'([^']+)'"#;
    GONE = r"(?i)\b(?:not|no longer|isn't|aren't|disappears?|disappeared|gone|vanish(?:es)?|removed|hidden|without|never)\b|n't\b";
}

/// The script in a text. None: it is one task.
pub fn script(text: &str) -> Option<Script> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let (logins, text) = login_list(&text);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut script = match lines.as_slice() {
        [] => return None,
        [one] => inline(one)?,
        _ => table(&lines)
            .or_else(|| gherkin(&lines))
            .or_else(|| list(&lines))
            .or_else(|| plain(&lines))?,
    };
    script
        .steps
        .retain(|s| !s.step.is_empty() || s.expect.is_some());
    if !logins.is_empty() {
        for_each_login(&mut script, &logins);
    }
    // Half of a step would do something else.
    let cut = |s: &str| s.chars().count() >= MAX_STEP && s.ends_with('\u{2026}');
    let half = |s: &ScriptStep| cut(&s.step) || s.expect.as_deref().is_some_and(cut);
    if script.steps.iter().any(half) {
        return None;
    }
    // One thing to do and what comes of it is a script too.
    let checks = script.steps.iter().any(|s| s.expect.is_some());
    (script.steps.len() >= 2 || (checks && script.steps.len() == 1 && lines.len() >= 2))
        .then_some(script)
}

/// One line of "Logins:". `step` is the sign-in for it, `expect` what comes
/// of it.
struct LoginLine {
    step: String,
    expect: Option<String>,
}

/// "Logins: admin, free user", or a line for each with what is expected:
/// "- free user -> \"Upgrade\" is shown", "- bob / wrong-1: \"Wrong password\"".
/// The rest of the text comes back without them, when a step uses them.
fn login_list(text: &str) -> (Vec<LoginLine>, String) {
    patterns! {
        HEAD = r"(?i)^\s*(?:(?:test |saved )?(?:logins|accounts)|(?:for|with|sign in (?:as|with)|log in (?:as|with)) (?:each|every)(?: (?:of these|of the))? (?:logins?|accounts?|users?)|cuentas|usuarios|contas|usuários|लॉगिन|账号|ログイン)\s*[:：]\s*(.*)$";
        ITEM = r"^\s*[-*•◦–]\s+(.+)$";
        PAIR = r#"^(\S+)\s+/\s+(\S+)$"#;
        SAYS = r#"^(.+?)\s*[:：]\s+(.+)$"#;
    }
    let none = || (Vec::new(), text.to_string());
    let lines: Vec<&str> = text.lines().collect();
    let Some((at, rest)) = lines.iter().enumerate().find_map(|(i, line)| {
        let found = HEAD.captures(line)?;
        Some((i, found.get(1)?.as_str().trim()))
    }) else {
        return none();
    };
    if !lines.iter().any(|l| EACH.is_match(l) && !HEAD.is_match(l)) {
        return none();
    }
    let mut end = at + 1;
    let items: Vec<String> = match rest.is_empty() {
        false => rest.split([',', ';']).map(str::to_string).collect(),
        true => {
            let own = lines[end..].iter().map_while(|line| ITEM.captures(line));
            let own: Vec<String> = own.map(|found| found[1].to_string()).collect();
            end += own.len();
            own
        }
    };
    let made = |item: &String| {
        let read = step(item);
        let (who, expect) = match (read.expect, SAYS.captures(&read.step)) {
            (None, Some(says)) => (clean(&says[1]), Some(clean(&says[2]))),
            (expect, _) => (read.step, expect),
        };
        let step = match PAIR.captures(&who) {
            Some(pair) => format!("Sign in as \"{}\" with password \"{}\"", &pair[1], &pair[2]),
            None => format!("Sign in as \"{}\"", who.trim_matches(['"', '“', '”'])),
        };
        (!who.is_empty()).then_some(LoginLine { step, expect })
    };
    let logins: Vec<LoginLine> = items.iter().filter_map(made).collect();
    if logins.is_empty() {
        return none();
    }
    let rest: Vec<&str> = lines[..at].iter().chain(&lines[end..]).copied().collect();
    (logins, rest.join("\n"))
}

/// All steps once for each login. What a login expects belongs to its sign-in.
fn for_each_login(script: &mut Script, logins: &[LoginLine]) {
    let round = std::mem::take(&mut script.steps);
    for login in logins {
        for one in &round {
            let mut one = one.clone();
            if EACH.is_match(&one.step) {
                one.step.clone_from(&login.step);
                if login.expect.is_some() {
                    one.expect.clone_from(&login.expect);
                }
            }
            script.steps.push(one);
        }
    }
}

fn clean(text: &str) -> String {
    let text = text.trim().trim_matches('*').trim();
    // Spaces in a text to type are a part of it. Meanwhile each is a
    // character that no text has.
    const SPACE: &str = "\u{e000}";
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for own in quoted_in(text) {
        out += &text[at..own.start];
        out += &text[own.clone()].replace(' ', SPACE);
        at = own.end;
    }
    out += &text[at..];
    one_line(&out, MAX_STEP).replace(SPACE, " ")
}

/// Where the texts in quotes stand, without their quotes.
fn quoted_in(text: &str) -> Vec<std::ops::Range<usize>> {
    let own = |found: regex::Captures| found.iter().skip(1).flatten().next().map(|m| m.range());
    QUOTED.captures_iter(text).filter_map(own).collect()
}

/// The text with an x for every byte that stands in quotes.
fn without_quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for own in quoted_in(text) {
        out += &text[at..own.start];
        out += &"x".repeat(own.len());
        at = own.end;
    }
    out + &text[at..]
}

/// A step with what it expects taken out of its words.
fn step(text: &str) -> ScriptStep {
    let text = clean(text);
    let made = |step: &str, expect: &str| {
        let expect = clean(expect);
        ScriptStep {
            step: clean(step.trim_end_matches(['.', ',', ';', ' '])),
            expect: (!expect.is_empty()).then_some(expect),
            ..ScriptStep::default()
        }
    };
    if let Some(found) = EXPECTED.captures(&text) {
        return made("", &found[1]);
    }
    // Not in a text that is to be typed: `Type "Go -> Next" into Name`.
    let outside = without_quoted(&text);
    let split = |re: &Regex| {
        let found = re.captures(&outside)?;
        let (all, what) = (found.get(0)?.start(), found.get(1)?.range());
        Some((&text[..all], &text[what]))
    };
    if let Some((what, expect)) = split(&EXPECTED_WITHIN) {
        return made(what, expect);
    }
    if let Some((what, expect)) = split(&ARROW).filter(|(_, how)| SAYS_HOW.is_match(how)) {
        return made(what, expect);
    }
    if let Some(found) = LOOKS.captures(&text) {
        return made("", &found[1]);
    }
    if SHOULD.is_match(&text) {
        return made("", &text);
    }
    ScriptStep {
        step: text,
        ..ScriptStep::default()
    }
}

/// Puts what a line expects to the step it belongs to.
fn expects(steps: &mut Vec<ScriptStep>, what: &str) {
    let what = clean(what);
    if what.is_empty() {
        return;
    }
    match steps.last_mut() {
        Some(last) => match &mut last.expect {
            Some(expect) => *expect = format!("{expect}, and {what}"),
            none => *none = Some(what),
        },
        None => steps.push(ScriptStep {
            expect: Some(what),
            ..ScriptStep::default()
        }),
    }
}

/// The lines in front of the steps: a title, and what goes for all of them.
fn front(lines: &[&str]) -> (String, String) {
    let mut title = String::new();
    let mut notes = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        match TITLE.captures(line) {
            Some(found) if title.is_empty() => title = clean(&found[1]),
            _ if i == 0 && title.is_empty() && !SETTING.is_match(line) => title = clean(line),
            _ => notes.push(clean(line)),
        }
    }
    // "Steps:" says nothing.
    let bare = |s: &str| s.trim_end_matches([':', '：', '.']).trim().to_string();
    notes.retain(|n| !HEAD_STEP.is_match(&bare(n)));
    if HEAD_STEP.is_match(&bare(&title)) {
        title.clear();
    }
    let notes: String = notes.join("\n").chars().take(MAX_NOTES).collect();
    (title, notes)
}

/// "1. Open the shop 2. Press Buy": line breaks are lost when it is said or
/// pasted into a field of one line.
fn inline(line: &str) -> Option<Script> {
    let mut starts = Vec::new();
    // A number in a text to type is no step.
    let quoted = quoted_in(line);
    for found in INLINE.captures_iter(line) {
        let at = found.get(1)?.start();
        let own = !quoted.iter().any(|q| q.contains(&at));
        if own && found[1].parse() == Ok(starts.len() + 1) {
            let all = found.get(0)?;
            starts.push((all.start(), all.end()));
        }
    }
    if starts.len() < 2 {
        return None;
    }
    let ends = starts.iter().skip(1).map(|s| s.0).chain([line.len()]);
    let steps = starts.iter().zip(ends);
    let steps = steps
        .map(|(start, end)| step(&line[start.1..end]))
        .collect();
    let before = line[..starts[0].0].trim();
    let (title, notes) = match before.is_empty() {
        true => Default::default(),
        false => front(&[before]),
    };
    Some(Script {
        title,
        notes,
        steps,
    })
}

/// Stands for a "\|" meanwhile. No text has it.
const BAR: &str = "\u{e001}";

fn cells(line: &str) -> Vec<String> {
    let by = if line.contains('\t') { '\t' } else { '|' };
    // "A\|B" is a sign in a cell and not the end of one.
    let line = line.replace("\\|", BAR);
    let line = match by {
        '|' => line.trim().trim_start_matches('|').trim_end_matches('|'),
        _ => &line,
    };
    line.split(by)
        .map(|cell| clean(&cell.replace(BAR, "|")))
        .collect()
}

fn is_row(l: &str) -> bool {
    let bars = || l.replace("\\|", "").matches('|').count();
    l.contains('\t') || l.trim_start().starts_with('|') || bars() >= 2
}

/// Copied from a sheet (tabs), or written as a table (bars).
fn table(lines: &[&str]) -> Option<Script> {
    let first = lines.iter().position(|l| is_row(l))?;
    let end = lines[first..].iter().position(|l| !is_row(l));
    let end = end.map_or(lines.len(), |n| first + n);
    // A table of test data belongs to its scenario, which the model reads.
    if is_gherkin(lines) {
        return None;
    }
    let rows: Vec<Vec<String>> = lines[first..end]
        .iter()
        .filter(|l| !RULE.is_match(l))
        .map(|l| cells(l))
        .collect();
    let widest = rows.iter().map(Vec::len).max()?;
    if rows.len() < 2 || widest < 2 {
        return None;
    }
    let head = &rows[0];
    let column = |re: &Regex| head.iter().position(|c| re.is_match(c));
    // "Step" can be the column of the numbers.
    let numbers = |at: usize| {
        let mut cells = rows.iter().skip(1).filter_map(|r| r.get(at));
        cells.all(|c| c.is_empty() || c.parse::<u32>().is_ok())
    };
    let named = (0..head.len()).find(|at| HEAD_STEP.is_match(&head[*at]) && !numbers(*at));
    let (steps_at, expect_at, data_at) = match named {
        Some(at) => (at, column(&HEAD_EXPECT), column(&HEAD_DATA)),
        // Without names: a number or not, what to do, what comes of it.
        None => {
            let numbered = rows
                .iter()
                .all(|r| r[0].is_empty() || r[0].parse::<u32>().is_ok());
            let at = usize::from(numbered);
            (at, (widest > at + 1).then_some(at + 1), None)
        }
    };
    let cell = |row: &Vec<String>, at: Option<usize>| {
        at.and_then(|at| row.get(at)).cloned().unwrap_or_default()
    };
    let mut steps = Vec::new();
    for row in rows.iter().skip(usize::from(named.is_some())) {
        let mut one = step(MARK.replace(&cell(row, Some(steps_at)), "").as_ref());
        let data = cell(row, data_at);
        if !data.is_empty() && !one.step.is_empty() {
            one.step = format!("{} (with: {data})", one.step);
        }
        let expect = cell(row, expect_at);
        if one.step.is_empty() && one.expect.is_none() {
            // A row that goes on with what the one above expects.
            expects(&mut steps, &expect);
            continue;
        }
        steps.push(one);
        expects(&mut steps, &expect);
    }
    // Steps can stand in front of it too.
    let is_step = |l: &str| {
        let text = MARK.replace(l, "");
        text != l && STARTS.is_match(text.trim())
    };
    let front_end = lines[..first].iter().position(|l| is_step(l));
    let front_end = front_end.unwrap_or(first);
    let (title, notes) = front(&lines[..front_end]);
    let mut script = Script {
        title,
        notes,
        steps: Vec::new(),
    };
    goes_on(&mut script, &lines[front_end..first]);
    script.steps.extend(steps);
    // Nothing behind it is left out: another table, or steps in a list.
    let next = lines[end..].iter().position(|l| is_row(l));
    let next = next.map_or(lines.len(), |n| end + n);
    goes_on(&mut script, &lines[end..next]);
    if next < lines.len() {
        let more = table(&lines[next..])?;
        script.steps.extend(more.steps);
        script.note(&more.notes);
    }
    Some(script)
}

/// Lines between and behind tables: steps, headings and notes.
fn goes_on(script: &mut Script, lines: &[&str]) {
    if let Some(more) = list(lines).or_else(|| plain(lines)) {
        script.steps.extend(more.steps);
        script.note(&more.notes);
        return;
    }
    for line in lines {
        let text = MARK.replace(line, "");
        let text = text.trim();
        if EXPECTED.is_match(text) || STARTS.is_match(text) {
            script.steps.push(step(text));
        } else if !TITLE.is_match(line) {
            script.note(&clean(line));
        }
    }
}

/// Has it both a When and a Then?
fn is_gherkin(lines: &[&str]) -> bool {
    let has = |words: &[&str]| {
        lines.iter().any(|line| {
            let found = GHERKIN.captures(line).map(|f| f[1].to_lowercase());
            found.is_some_and(|w| words.contains(&w.as_str()))
        })
    };
    has(&["when", "cuando", "quando"]) && has(&["then", "entonces", "então"])
}

/// Given, When, Then.
fn gherkin(lines: &[&str]) -> Option<Script> {
    if !is_gherkin(lines) {
        return None;
    }
    let first = lines.iter().position(|l| GHERKIN.is_match(l))?;
    let mut steps = Vec::new();
    let mut looks = false;
    for line in &lines[first..] {
        let Some(found) = GHERKIN.captures(line) else {
            // "Scenario: ...", "@smoke". Anything else is no part of this
            // format, and leaving it out would pass for a whole run.
            if GHERKIN_HEAD.is_match(line) {
                continue;
            }
            return None;
        };
        match found[1].to_lowercase().as_str() {
            "then" | "entonces" | "então" => looks = true,
            "and" | "but" | "y" | "e" => {}
            _ => looks = false,
        }
        if looks {
            expects(&mut steps, &found[2]);
        } else {
            steps.push(step(&found[2]));
        }
    }
    let (title, notes) = front(&lines[..first]);
    Some(Script {
        title,
        notes,
        steps,
    })
}

/// Numbers or bullets. What has none goes on with the step above it.
fn list(lines: &[&str]) -> Option<Script> {
    let number = |line: &str| {
        let found = MARK.captures(line)?;
        let n = found.get(1).or(found.get(2)).map(|n| n.as_str());
        Some(n.map(|n| n.parse::<u32>().unwrap_or(0)))
    };
    let numbered = lines
        .iter()
        .filter(|l| matches!(number(l), Some(Some(_))))
        .count();
    let first = lines.iter().position(|l| match number(l) {
        Some(n) => n.is_some() || numbered == 0,
        None => false,
    })?;
    // "Expected: ..." and bullets under a number belong to it.
    let marked = |l: &str| matches!(number(l), Some(n) if n.is_some() || numbered == 0);
    if lines.iter().filter(|l| marked(l)).count() < 2 && lines.len() - first < 2 {
        return None;
    }
    let mut steps: Vec<ScriptStep> = Vec::new();
    for line in &lines[first..] {
        let text = MARK.replace(line, "").into_owned();
        if marked(line) {
            let one = step(&text);
            // "- Expected: the list is empty" in a list of bullets.
            if one.step.is_empty() && EXPECTED.is_match(&text) && !steps.is_empty() {
                expects(&mut steps, one.expect.as_deref().unwrap_or(""));
            } else {
                steps.push(one);
            }
            continue;
        }
        if TITLE.is_match(line) {
            continue;
        }
        let more = step(&text);
        if more.step.is_empty() {
            expects(&mut steps, more.expect.as_deref().unwrap_or(""));
        } else if let Some(last) = steps.last_mut() {
            match (&mut last.expect, last.step.is_empty()) {
                // The step only looks, and there is more to look for.
                (Some(expect), true) => *expect = clean(&format!("{expect} {}", more.step)),
                _ => last.step = clean(&format!("{} {}", last.step, more.step)),
            }
            if let Some(expect) = more.expect {
                expects(&mut steps, &expect);
            }
        }
    }
    let (title, notes) = front(&lines[..first]);
    Some(Script {
        title,
        notes,
        steps,
    })
}

/// A line for each step. An email or a note is not that, so most of them have
/// to begin like one.
fn plain(lines: &[&str]) -> Option<Script> {
    let begins = |l: &&&str| STARTS.is_match(l.trim()) || EXPECTED.is_match(l);
    let first = lines.iter().position(|l| begins(&l))?;
    let rest = &lines[first..];
    let steps = rest.iter().filter(begins).count();
    let long = rest.iter().any(|l| l.chars().count() > 300);
    if steps < 2 || steps * 4 < rest.len() * 3 || first > 6 || long {
        return None;
    }
    let mut steps: Vec<ScriptStep> = Vec::new();
    for line in rest {
        match EXPECTED.captures(line) {
            Some(found) => expects(&mut steps, &found[1]),
            None => steps.push(step(line)),
        }
    }
    let (title, notes) = front(&lines[..first]);
    Some(Script {
        title,
        notes,
        steps,
    })
}

// ---------------------------------------------------------------------------
// What needs no model
// ---------------------------------------------------------------------------

/// What is expected, when it is only that some words are there or are not.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Words {
    pub shown: Vec<String>,
    pub gone: Vec<String>,
    /// Not just anywhere in the window.
    pub on: Option<On>,
}

/// "the "Save" button", ""Checkout" in the page title".
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum On {
    Button,
    Link,
    Title,
}

/// Words around a quoted text that add nothing to "it is there".
const ADDS_NOTHING: &[&str] = &[
    "a",
    "an",
    "the",
    "text",
    "word",
    "words",
    "message",
    "page",
    "screen",
    "window",
    "is",
    "are",
    "be",
    "was",
    "shows",
    "show",
    "shown",
    "showing",
    "displays",
    "display",
    "displayed",
    "appears",
    "appear",
    "appeared",
    "visible",
    "see",
    "should",
    "you",
    "it",
    "that",
    "there",
    "with",
    "says",
    "say",
    "reads",
    "contains",
    "contain",
    "containing",
    "includes",
    "on",
    "in",
    "and",
    "or",
    "now",
    "not",
    "no",
    "longer",
    "isn't",
    "aren't",
    "disappears",
    "disappeared",
    "gone",
    "still",
    "present",
    "opens",
    "does",
    "do",
    "doesn't",
    "don't",
    "user",
    "i",
    "will",
    "to",
    "of",
    "this",
    "aparece",
    "se",
    "ve",
    "muestra",
    "el",
    "la",
    "mensaje",
    "texto",
    "página",
    "mostra",
    "o",
    "mensagem",
    "दिखता",
    "है",
    "दिखे",
];

pub(crate) fn words(expect: &str) -> Option<Words> {
    patterns! {
        // Between two things that are expected. Quoted texts are gone by then.
        NEXT = r"(?i)[,;.]|\b(?:and|but|while|y|e|pero|mas)\b|&";
        // The clause says how it is, and does not leave it to the other one.
        SAYS = r"(?i)\b(?:is|are|be|was|shows?|shown|showing|displays?|displayed|appears?|appeared|visible|see|there|says?|reads|contains|has|have|no|without|gone)\b";
        NO = r"(?i)\bno\b";
        // "Does not disappear" and "is no longer hidden" say that it is there.
        DENIED = r"(?i)(?:\b(?:not|no longer|isn't|aren't|never|no|without)\b|n't\b).*\b(?:disappear\w*|gone|vanish\w*|removed|hidden|without|missing)\b";
    }
    let quoted: Vec<String> = QUOTED
        .captures_iter(expect)
        .map(|c| {
            let text = c.iter().skip(1).flatten().next();
            text.map_or(String::new(), |m| m.as_str().trim().to_string())
        })
        .collect();
    if quoted.is_empty() || quoted.iter().any(String::is_empty) {
        return None;
    }
    // Each quoted text becomes a mark that no text holds.
    let marks = "\u{1}";
    let clean = expect.replace(marks, " ");
    let around = QUOTED.replace_all(&clean, format!(" {marks} ").as_str());
    let small = around.to_lowercase();
    let others = small
        .split(|c: char| {
            !c.is_alphanumeric() && c != '\'' && !unicode_normalization::char::is_combining_mark(c)
        })
        .filter(|w| !w.is_empty());
    // A heading or an error is more than words that are there, and "A" or "B"
    // is not both.
    let mut on = None;
    for word in others {
        let kind = match word {
            "button" => On::Button,
            "link" => On::Link,
            "title" => On::Title,
            "or" => return None,
            word if ADDS_NOTHING.contains(&word) => continue,
            _ => return None,
        };
        // Which of several texts it is for, nobody knows.
        if quoted.len() > 1 || on.replace(kind).is_some() {
            return None;
        }
    }
    let gone = |clause: &str| GONE.is_match(clause) || NO.is_match(clause);
    let mut texts = quoted.into_iter();
    if NEXT.split(&around).any(|clause| DENIED.is_match(clause)) {
        return None;
    }
    if !gone(&around) {
        return Some(Words {
            shown: texts.collect(),
            gone: Vec::new(),
            on,
        });
    }
    // "A" is shown and "B" is not: each clause has to say it for its own.
    let mut words = Words {
        on,
        ..Words::default()
    };
    for clause in NEXT.split(&around) {
        let own: Vec<String> = texts.by_ref().take(clause.matches(marks).count()).collect();
        match own.is_empty() {
            true if gone(clause) => return None,
            true => {}
            false if own.len() > 1 || !SAYS.is_match(clause) && !gone(clause) => return None,
            false if gone(clause) => words.gone.extend(own),
            false => words.shown.extend(own),
        }
    }
    Some(words)
}

/// `Type "ada" into Username`, `Fill in Email with ada@example.com`.
pub(crate) fn fill(step: &str) -> Option<(String, String)> {
    patterns! {
        INTO = r#"(?i)^(?:type|enter|write|input|put) (?:in )?(?:"([^"]*)"|“([^”]*)”|'([^']*)'|(\S+)) (?:in|into|in to|to|as) (?:the |your )?(.+?)(?: (?:field|box|input|textbox|text box))?\.?$"#;
        WITH = r#"(?i)^(?:fill in|fill|set) (?:the |your )?(.+?)(?: (?:field|box|input|textbox|text box))? (?:with|to|as) (?:"([^"]*)"|“([^”]*)”|'([^']*)'|(\S+?))\.?$"#;
    }
    let name = |s: &str| {
        let s = s.trim().trim_matches(['"', '“', '”', '\'']).trim();
        (!s.is_empty() && s.split_whitespace().count() <= 6).then(|| s.to_string())
    };
    let first = |c: &regex::Captures, at: std::ops::Range<usize>| {
        at.filter_map(|i| c.get(i))
            .next()
            .map(|m| m.as_str().to_string())
    };
    if let Some(found) = INTO.captures(step) {
        return Some((name(&found[5])?, first(&found, 1..5)?));
    }
    let found = WITH.captures(step)?;
    Some((name(&found[1])?, first(&found, 2..6)?))
}

/// A sign-in: `Sign in as admin`, `Log in as "bob" with password "wrong"`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SignIn {
    /// A saved login's name, or a made-up username.
    pub who: String,
    /// Made up, and written in the script.
    pub password: Option<String>,
}

pub(crate) fn sign_in(step: &str) -> Option<SignIn> {
    patterns! {
        AS = r#"(?i)^(?:please )?(?:(?:log|sign)[ -]?in|inicia(?:r)? sesión|(?:faça|fazer) login|entre|entrar) (?:as|with|using|como|com|con) (?:the |a |an |el |la |o )?(?:saved )?(?:(?:login|user(?:name)?|account|usuario|usuário|cuenta|conta) )?(.+?)\.?$"#;
        THERE = r#"^["“「]?([^"”」]+?)["”」]?\s*(?:से (?:लॉग|साइन) ?इन(?: करें| करो)?|でログイン(?:する)?|でサインイン(?:する)?)[.。।]?$"#;
        HERE = r#"^(?:用|以|使用)\s*["“「]?([^"”」]+?)["”」]?\s*(?:的?账号|的?身份)?\s*(?:登录|登入)[.。]?$"#;
        AND = r#"(?i)^(.+?),? (?:and|with|using|y|con|e|com)(?: the| la| a)? (?:(?:wrong|invalid|bad|incorrect) )?(?:password|contraseña|senha) (?:"([^"]+)"|“([^”]+)”|'([^']+)'|(\S+))$"#;
    }
    let found = AS
        .captures(step)
        .or_else(|| THERE.captures(step))
        .or_else(|| HERE.captures(step))?;
    let words = found.get(1)?.as_str().trim();
    let (who, password) = match AND.captures(words) {
        Some(both) => {
            let password = (2..=5).find_map(|i| both.get(i))?;
            let who = both.get(1)?.as_str().to_string();
            (who, Some(password.as_str().to_string()))
        }
        None => (words.to_string(), None),
    };
    let quoted = QUOTED
        .captures(&who)
        .filter(|c| c.get(0).is_some_and(|m| m.start() == 0));
    let quoted = quoted.and_then(|c| c.iter().skip(1).flatten().next().map(|m| m.as_str()));
    let who = quoted.unwrap_or(&who).trim().to_string();
    (!who.is_empty()).then_some(SignIn { who, password })
}

impl SignIn {
    /// The one of these it means: "the admin user" can be "admin", when there
    /// is no "admin user".
    pub fn pick<'a>(&self, names: impl Iterator<Item = &'a str> + Clone) -> Option<&'a str> {
        let plain = login_name;
        let who = plain(&self.who);
        let short = [" login", " user", " account"]
            .iter()
            .find_map(|kind| who.strip_suffix(kind));
        let mut again = names.clone();
        let mut names = names;
        names
            .find(|n| plain(n) == who)
            .or_else(|| again.find(|n| Some(plain(n).as_str()) == short))
    }
}

fn login_name(name: &str) -> String {
    crate::safety::normalize(name).trim().to_string()
}

/// "Admin" for one site and "admin" for another are the same name in a script.
pub(crate) fn same_login(a: &str, b: &str) -> bool {
    login_name(a) == login_name(b)
}

/// Is it a step that signs out?
pub(crate) fn signs_out(step: &str) -> bool {
    patterns! {
        OUT = r#"(?i)^(?:please )?(?:(?:press|click|tap|hit)(?: on)? )?(?:the )?["“']?(?:log|sign)[ -]?out["”']?(?: button| link)?(?: of (?:the |my )?(?:site|shop|app|account))?\.?$|^(?:cierra sesión|cerrar sesión|sair|sa(?:ia|ir) da conta)\.?$|^(?:लॉग ?आउट|साइन ?आउट)|^(?:退出(?:登录)?|登出|ログアウト)"#;
    }
    OUT.is_match(step.trim())
}

/// Is this what a password field is called? [`masked`] goes by it, so a
/// made-up one is typed into no other field.
pub(crate) fn names_a_password(field: &str) -> bool {
    patterns! {
        FIELD = r"(?i)\b(?:password|passphrase|pass phrase|passcode|pwd|passwort|contraseña|senha)\b|पासवर्ड|密码|パスワード";
    }
    FIELD.is_match(field)
}

patterns! {
    GIVEN = r#"(?i)((?:\b(?:password|passphrase|passcode|pwd|passwort|contraseña|senha)|पासवर्ड|密码|パスワード)\s*[:=：]\s*)("[^"]+"|“[^”]+”|'[^']+'|[^\s,;]+)"#;
    BESIDE = r#"(?i)((?:\b(?:password|passphrase|passcode|pwd|passwort|contraseña|senha)|पासवर्ड|密码|パスワード)\s+)("[^"]+"|“[^”]+”|'[^']+')"#;
}

fn passwords_in(text: &str) -> Vec<String> {
    if let Some((field, secret)) = fill(text) {
        if names_a_password(&field) && !secret.is_empty() {
            return vec![secret];
        }
    }
    if let Some(password) = sign_in(text).and_then(|s| s.password) {
        return vec![password];
    }
    let given = GIVEN.captures_iter(text).chain(BESIDE.captures_iter(text));
    let own = given.map(|found| found[2].trim_matches(['"', '“', '”', '\'']).to_string());
    own.filter(|s| !s.is_empty() && s != HIDDEN).collect()
}

/// Takes these out. A short one only as a word of its own.
pub(crate) fn hide(text: &str, secrets: &[String]) -> String {
    let mut text = text.to_string();
    for secret in secrets {
        let short = secret.chars().count() < 6;
        for (from, to) in places_of(&text, secret, short).into_iter().rev() {
            text.replace_range(from..to, HIDDEN);
        }
    }
    text
}

/// The text without the passwords that stand in it.
pub(crate) fn masked(text: &str) -> String {
    let own = passwords_in(text);
    let whole = fill(text).is_some() || sign_in(text).is_some_and(|s| s.password.is_some());
    if whole && !own.is_empty() {
        return text.replace(&own[0], HIDDEN);
    }
    let text = GIVEN.replace_all(text, format!("${{1}}{HIDDEN}"));
    BESIDE
        .replace_all(&text, format!("${{1}}{HIDDEN}"))
        .into_owned()
}

/// Does the step begin somewhere anew, so that it can work although the ones
/// before it did not?
pub(crate) fn begins_anew(step: &str) -> bool {
    patterns! {
        ANEW = r"(?i)^(?:please )?(?:re)?(?:open|launch|start|go (?:back )?to|navigate to|visit|load|abre|ve a|acesse|abra|खोलें|打开)\b";
    }
    ANEW.is_match(step.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "step => expect" for each.
    fn read(text: &str) -> Vec<String> {
        let Some(script) = script(text) else {
            return Vec::new();
        };
        let line = |s: ScriptStep| match s.expect {
            Some(expect) => format!("{} => {expect}", s.step),
            None => s.step,
        };
        script.steps.into_iter().map(line).collect()
    }

    #[test]
    fn numbered_steps_with_what_they_expect() {
        let text = "Checkout test\nTest site: shop.example.com\n\n1. Open shop.example.com\n   Expected: The shop opens\n2. Click \"Blue mug\"\n3) Press Add to cart -> the cart shows 1\nStep 4: Verify that \"Total $18\" is shown\n5. Open File -> Print\n";
        assert_eq!(
            read(text),
            [
                "Open shop.example.com => The shop opens",
                "Click \"Blue mug\"",
                "Press Add to cart => the cart shows 1",
                " => \"Total $18\" is shown",
                "Open File -> Print",
            ]
        );
        let script = script(text).unwrap();
        assert_eq!(script.title, "Checkout test");
        assert_eq!(script.notes, "Test site: shop.example.com");
        assert!(script.is_sound());
        assert!(script.text().contains("4. Check: \"Total $18\" is shown"));
    }

    #[test]
    fn a_script_without_its_line_breaks() {
        let text = "Login test: 1. Open acme.test 2. Type \"ada\" into Username 3. Press Log in. Expected: Welcome";
        assert_eq!(
            read(text),
            [
                "Open acme.test",
                "Type \"ada\" into Username",
                "Press Log in => Welcome"
            ]
        );
    }

    #[test]
    fn a_test_site_counts_unless_the_script_says_more_about_it() {
        let sites = |title: &str, step: &str| {
            let text = format!("{title}\nTest site: shop.example.com\n1. Open it\n2. {step}");
            script(&text).unwrap().test_sites()
        };
        assert_eq!(sites("Checkout", "Press Pay"), ["shop.example.com"]);
        for (title, step) in [
            ("Live checkout: ask before paying", "Press Pay"),
            ("Checkout on production", "Press Pay"),
            ("Checkout", "Press Pay, but ask me first"),
            ("Checkout", "Fill the form and don't pay"),
            ("भुगतान से पहले पूछें", "Press Pay"),
        ] {
            assert!(sites(title, step).is_empty(), "{title}: {step}");
        }
    }

    #[test]
    fn no_name_of_a_script_holds_its_password() {
        let text = "Password: hunter2x\n1. Type \"hunter2x\" into Notes\n2. Press Save";
        let made = script(text).unwrap();
        let shown = made.without_passwords(&made.steps[0].label());
        assert!(!shown.contains("hunter2x") && shown.contains("into Notes"), "{shown}");

        let text = "# Sign-in, password: hunter2x\n1. Type \"hunter2x\" into Notes\n2. Press Save";
        let made = script(text).unwrap();
        for text in [&made.title, &made.steps[0].step] {
            assert!(!made.without_passwords(text).contains("hunter2x"));
        }
        let text = "# Wrong password: error shown\n1. Open it\n2. Press Save";
        assert!(script(text).unwrap().secrets().is_empty());
    }

    #[test]
    fn a_table_from_a_sheet() {
        let text = "Step\tAction\tTest data\tExpected result\n1\tOpen the login page\t\tThe form is visible\n2\tEnter the username\tada\t\n3\tPress Log in\t\t\"Welcome, Ada\" is shown";
        // "Step" is the first column that is called one, and only a number.
        let steps = read(text);
        assert_eq!(steps.len(), 3, "{steps:?}");
        assert_eq!(steps[0], "Open the login page => The form is visible");
        assert_eq!(steps[1], "Enter the username (with: ada)");
        let bars = "| # | Step | Expected |\n|---|------|----------|\n| 1 | Open acme.test | It loads |\n| 2 | Click Sign up | The form opens |";
        assert_eq!(
            read(bars),
            [
                "Open acme.test => It loads",
                "Click Sign up => The form opens"
            ]
        );
        let quoted = "1. Type \"Item 2. draft\" into Name 2. Press Save";
        assert_eq!(
            read(quoted),
            ["Type \"Item 2. draft\" into Name", "Press Save"]
        );
        let typed = "1. Type \"Go -> Next\" into Name\n2. Type \"a. Expected: b\" into Note. Expected: \"b\" is shown\n3. Press Save -> \"Saved -> 1\" is shown";
        assert_eq!(
            read(typed),
            [
                "Type \"Go -> Next\" into Name",
                "Type \"a. Expected: b\" into Note => \"b\" is shown",
                "Press Save => \"Saved -> 1\" is shown"
            ]
        );
        let long = format!("1. Type \"{}\" into Note\n2. Press Save", "a ".repeat(600));
        assert!(script(&long).is_none());
        let spaces = "1. Type  \"a  b\"  into   Name\n2. Press Save";
        assert_eq!(read(spaces)[0], "Type \"a  b\" into Name");
        let typed = fill(&script(spaces).unwrap().steps[0].step);
        assert_eq!(typed, Some(("Name".into(), "a  b".into())));
        let bar = "| Step | Expected |\n|---|---|\n| Type \"A\\|B\" into Name | \"A\\|B\" is shown |\n| Press Save | It is saved |";
        assert_eq!(read(bar)[0], "Type \"A|B\" into Name => \"A|B\" is shown");
        // Nothing around a table is lost: the run would pass without it.
        let more = "1. Open acme.test\n\n| Step | Expected |\n|---|---|\n| Press Log in | It loads |\n\n## Cart\n| Step | Expected |\n|---|---|\n| Press Buy | \"Thanks\" is shown |\n\n1. Press Log out\n2. Verify that \"Bye\" is shown";
        assert_eq!(
            read(more),
            [
                "Open acme.test",
                "Press Log in => It loads",
                "Press Buy => \"Thanks\" is shown",
                "Press Log out",
                " => \"Bye\" is shown"
            ]
        );
        let one = "| Step | Expected |\n|---|---|\n| Press Log in | It loads |\nThen press Log out\nPress Close";
        assert_eq!(read(one)[1..], ["Then press Log out", "Press Close"]);
        // Its table of examples is for the model.
        let outline = "Scenario Outline: sign in\nGiven the shop is open\nWhen I sign in as <user>\nThen I see \"Hi\"\nExamples:\n| user |\n| ada |\n| bo |";
        assert!(script(outline).is_none());

        let bare = "1\tOpen acme.test\tIt loads\n2\tClick Sign up\tThe form opens";
        assert_eq!(read(bare), read(bars));
    }

    #[test]
    fn given_when_then() {
        let text = "Scenario: Wrong password\n  Given I open acme.test/login\n  When I enter \"ada\" as the username\n  And I press Log in\n  Then I see \"Wrong password\"\n  And the form is still there";
        assert_eq!(
            read(text),
            [
                "I open acme.test/login",
                "I enter \"ada\" as the username",
                "I press Log in => I see \"Wrong password\", and the form is still there",
            ]
        );
        assert_eq!(script(text).unwrap().title, "Wrong password");
    }

    #[test]
    fn bullets_and_bare_lines() {
        assert_eq!(
            read("- [ ] Open the app\n- [ ] Press New\n- Expected: an empty note"),
            ["Open the app", "Press New => an empty note"]
        );
        assert_eq!(
            read("Open notes.test\nClick New note\nType \"hello\" into Title\nMake sure \"hello\" is in the list"),
            [
                "Open notes.test",
                "Click New note",
                "Type \"hello\" into Title",
                " => \"hello\" is in the list",
            ]
        );
        assert_eq!(
            read("1. Abre acme.test\n2. Pulsa Entrar\nResultado esperado: aparece \"Hola\""),
            ["Abre acme.test", "Pulsa Entrar => aparece \"Hola\""]
        );
    }

    #[test]
    fn what_is_one_task() {
        for text in [
            "open Notes",
            "make a list with 1. milk and bread",
            "reply to this:\nHi Ada,\nthe report is ready.\nBest, Bo",
            "Write this down:\nThe meeting is at 5.\nBring the slides.",
            "Hi Sam,\nplease send me the numbers.\nThanks",
            "",
        ] {
            assert_eq!(script(text), None, "{text}");
        }
        assert_eq!(
            read("Check the box \"I agree\"\nPress Next"),
            ["Check the box \"I agree\"", "Press Next"]
        );
    }

    #[test]
    fn expectations_that_need_no_model() {
        let is = |expect: &str, shown: &[&str], gone: &[&str]| {
            let list = |texts: &[&str]| texts.iter().map(|t| t.to_string()).collect();
            let want = Words {
                shown: list(shown),
                gone: list(gone),
                on: None,
            };
            assert_eq!(words(expect), Some(want), "{expect}");
        };
        is("\"Welcome, Ada\" is shown", &["Welcome, Ada"], &[]);
        is("I see “Wrong password”", &["Wrong password"], &[]);
        is("the message 'Required' appears", &["Required"], &[]);
        let on = |expect: &str| words(expect).and_then(|w| w.on);
        assert_eq!(on("the \"Save\" button is visible"), Some(On::Button));
        assert_eq!(
            on("\"Success\" is shown in the page title"),
            Some(On::Title)
        );
        assert_eq!(on("the \"Orders\" link is gone"), Some(On::Link));
        is("\"Draft\" is no longer visible", &[], &["Draft"]);
        for turned in [
            "\"Draft\" does not disappear",
            "\"Draft\" is no longer hidden",
            "\"Draft\" isn't gone",
        ] {
            assert_eq!(words(turned), None, "{turned}");
        }
        is("the text \"Draft\" does not appear", &[], &["Draft"]);
        is("\"A\" and \"B\" are shown", &["A", "B"], &[]);
        is(
            "\"Success\" is shown and \"Error\" is not shown",
            &["Success"],
            &["Error"],
        );
        is(
            "\"Draft\" is gone, \"Sent, today\" is shown",
            &["Sent, today"],
            &["Draft"],
        );
        for text in [
            "the \"Save\" button is disabled",
            "\"A\" or \"B\" is shown",
            "\"Blue mug\" comes first",
            "the cart shows 1 item",
            "\"Total\" is above \"Pay\"",
            "\"Error\" is shown in red",
            "the error 'Required' appears",
            "\"Orders\" is the heading",
            "the \"Save\" button and \"Total\" are shown",
            // Is A there or not?
            "\"A\" and \"B\" are not shown",
            "\"A\", not \"B\"",
        ] {
            assert_eq!(words(text), None, "{text}");
        }
    }

    #[test]
    fn a_list_of_logins_does_the_steps_for_each() {
        let text = "Sign-in test\nTest site: localhost:3000\n\nLogins:\n- admin -> \"Welcome, admin\" is shown\n- expired user: \"Your plan ended\" is shown\n- bob / wrong-1 => \"Wrong password\" is shown\n\n1. Open localhost:3000/login\n2. Sign in with each login\n3. Press Log out";
        let made = script(text).unwrap();
        assert_eq!(made.title, "Sign-in test");
        assert_eq!(made.notes, "Test site: localhost:3000");
        let open = "Open localhost:3000/login";
        assert_eq!(
            read(text),
            [
                open,
                "Sign in as \"admin\" => \"Welcome, admin\" is shown",
                "Press Log out",
                open,
                "Sign in as \"expired user\" => \"Your plan ended\" is shown",
                "Press Log out",
                open,
                "Sign in as \"bob\" with password \"wrong-1\" => \"Wrong password\" is shown",
                "Press Log out",
            ]
        );
        assert!(made.has_password() && !made.text().contains("wrong-1"));
        assert_eq!(
            read("Logins: admin, free user\n1. Open the shop\n2. Log in as {login}"),
            [
                "Open the shop",
                "Sign in as \"admin\"",
                "Open the shop",
                "Sign in as \"free user\""
            ]
        );
        // Nothing signs in with them.
        let text = "Accounts: two\n1. Open the shop\n2. Press Buy";
        assert_eq!(read(text), ["Open the shop", "Press Buy"]);
    }

    #[test]
    fn sign_ins() {
        let is = |step: &str, who: &str, password: Option<&str>| {
            let want = SignIn {
                who: who.into(),
                password: password.map(str::to_string),
            };
            assert_eq!(sign_in(step), Some(want), "{step}");
        };
        is("Sign in as admin", "admin", None);
        is("Log in as \"free user\".", "free user", None);
        let picks =
            |step: &str, names: &[&'static str]| sign_in(step).unwrap().pick(names.iter().copied());
        let as_admin = "log in as the admin user";
        assert_eq!(picks(as_admin, &["user", "Admin"]), Some("Admin"));
        assert_eq!(
            picks(as_admin, &["admin", "Admin user"]),
            Some("Admin user")
        );
        let free = "Log in with the \"free user\" login";
        assert_eq!(picks(free, &["user", "free user"]), Some("free user"));
        assert_eq!(picks(free, &["user", "admin"]), None);
        is("Inicia sesión como admin", "admin", None);
        is("\"admin\" से लॉग इन करें", "admin", None);
        is("用“admin”登录", "admin", None);
        is("「admin」でログイン", "admin", None);
        let made_up = "Sign in as \"bob@example.com\" with the wrong password \"nope\"";
        is(made_up, "bob@example.com", Some("nope"));
        is("Log in as bob and password nope", "bob", Some("nope"));
        for step in ["Press Log in", "Log in", "Sign in"] {
            assert_eq!(sign_in(step), None, "{step}");
        }
        assert!(signs_out("Press Log out") && signs_out("Sign out") && signs_out("Log out."));
        assert!(!signs_out("Press Log out of all devices"));
        assert!(!signs_out("Press Log in"));
    }

    #[test]
    fn a_password_in_a_script_is_not_shown() {
        for (text, shown) in [
            (
                "Type \"hunter2\" into Password",
                "Type \"•••\" into Password",
            ),
            (
                "Enter hunter2 in the password field",
                "Enter ••• in the password field",
            ),
            (
                "Sign in as \"bob\" with password \"hunter2\"",
                "Sign in as \"bob\" with password \"•••\"",
            ),
            (
                "Username: ada\nPassword: hunter2",
                "Username: ada\nPassword: •••",
            ),
            ("Type \"ada\" into Username", "Type \"ada\" into Username"),
            ("Press Forgot password", "Press Forgot password"),
        ] {
            assert_eq!(masked(text), shown);
        }
    }

    #[test]
    fn steps_that_fill_a_field() {
        let is = |step: &str| fill(step);
        let some = |field: &str, text: &str| Some((field.to_string(), text.to_string()));
        assert_eq!(
            is("Type \"ada lovelace\" into the Name field"),
            some("Name", "ada lovelace")
        );
        assert_eq!(
            is("Enter ada@example.com in Email"),
            some("Email", "ada@example.com")
        );
        assert_eq!(
            is("Fill in Email with ada@example.com."),
            some("Email", "ada@example.com")
        );
        assert_eq!(is("Type \"\" into Name"), some("Name", ""));
        for step in [
            "Type your name",
            "Enter the shop",
            "Fill in the form",
            "Type hello world into Name",
        ] {
            assert_eq!(is(step), None, "{step}");
        }
    }
}
