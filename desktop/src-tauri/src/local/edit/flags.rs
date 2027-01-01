//! An edit as an agent types it: the flags of `clipy edit`, for an agent that
//! has only the app and a shell. Flags and not JSON, because PowerShell takes
//! the quotes out of a JSON argument.

use std::sync::LazyLock;

use regex::Regex;

use super::ask::{Ask, Lines, Part};

pub(crate) const HELP: &str = r#"To change it, run the same command with any of these behind the recording:
  --cut <part>       cut this part. Repeat it for more
  --keep <part>      bring this part back
  --only <part>      cut everything else. Repeat it to keep more parts
  --silences         cut every pause longer than 0.7 seconds
  --ums              cut every "um" and "uh"
  --captions         write what is said into the picture
  --zoom             zoom in on every click
  --music <file>     play this music file under it, quieter while somebody speaks
  --no-silences, --no-ums, --no-captions, --no-zoom, --no-music   take that off again
  --say "<sentence>" one short sentence for the person: what you did
  --undo             take the last change by an agent back
  --undo <number>    take this change of the list back, or all by an agent in
                     2-4. Repeat it for more

A part is a line or lines, some exact words of a line, or a time:
  4    4-9    "4: the exact words"    12.5s-20s    1:05-1:20

Every change adds to the ones before it. The person sees it in the app at
once, can undo it, and saves the result themselves as a new video.

One run is one change, whatever flags it has. Use one run for each thing the
person asks for, so that each can be undone by itself. The list of changes
comes with every answer. To undo, use --undo and not the opposite flag: the
edit gets back just what it was, and the changes after it stay. A change that
the person made goes only when they ask for that. If what they want undone took
several runs, name all of them. An undo is not in the list: to take one back,
make the change again."#;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Flags {
    pub ask: Ask,
    pub undo: Option<Undo>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Undo {
    /// The last change that an agent made.
    Last,
    /// The changes with these numbers, from and to, both included.
    Named(Vec<(u64, u64)>),
}

pub(crate) fn read(args: &[String]) -> Result<Flags, String> {
    let mut flags = Flags::default();
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let (name, joined) = arg.split_once('=').map_or((arg.as_str(), None), |(name, value)| (name, Some(value)));
        if name == "--undo" {
            let which = joined.map(|text| numbers(text).ok_or_else(|| format!("\"{text}\" is not the number of a change, like 3 or 2-4.")));
            let next = || args.next_if(|next| numbers(next).is_some()).and_then(|next| numbers(next));
            flags.undo = Some(match (flags.undo.take(), which.transpose()?.or_else(next)) {
                (None, None) => Undo::Last,
                (None, Some(more)) => Undo::Named(vec![more]),
                (Some(Undo::Named(mut named)), Some(more)) => {
                    named.push(more);
                    Undo::Named(named)
                }
                _ => return Err("Give each --undo the number of a change.".into()),
            });
            continue;
        }
        let mut value = || {
            joined.or_else(|| args.next().map(String::as_str)).ok_or_else(|| format!("{name} needs something behind it."))
        };
        let ask = &mut flags.ask;
        match name {
            "--cut" => ask.cut.push(part(value()?)?),
            "--keep" => ask.keep.push(part(value()?)?),
            "--only" => ask.only.push(part(value()?)?),
            "--say" => ask.say = Some(value()?.to_string()),
            "--silences" => ask.silences = Some(true),
            "--no-silences" => ask.silences = Some(false),
            "--ums" => ask.ums = Some(true),
            "--no-ums" => ask.ums = Some(false),
            "--captions" => ask.captions = Some(true),
            "--no-captions" => ask.captions = Some(false),
            "--zoom" => ask.zoom = Some(true),
            "--no-zoom" => ask.zoom = Some(false),
            "--music" => ask.music = Some(file(value()?)?),
            "--no-music" => ask.music = Some(String::new()),
            _ => return Err(format!("\"{arg}\" is not something this command knows.\n\n{HELP}")),
        }
    }
    let changes = Ask { say: None, ..flags.ask.clone() } != Ask::default();
    if flags.undo.is_some() && changes {
        return Err("--undo goes alone. Undo first, then make the change.".into());
    }
    if flags.undo.is_none() && !changes {
        return Err(format!("That changes nothing.\n\n{HELP}"));
    }
    Ok(flags)
}

/// `3` or `2-4`, as the list of changes numbers them.
fn numbers(text: &str) -> Option<(u64, u64)> {
    let (from, to) = text.split_once('-').unwrap_or((text, text));
    let (from, to) = (from.trim().parse().ok()?, to.trim().parse().ok()?);
    (0 < from && from <= to).then_some((from, to))
}

/// The app does not know in which folder the agent is.
fn file(path: &str) -> Result<String, String> {
    if !std::path::Path::new(path).is_absolute() {
        return Err(format!("Give the whole path of the music file, not \"{path}\"."));
    }
    Ok(path.to_string())
}

/// `4`, `4-9`, `4: some words`, `12.5s-20s` or `1:05-1:20`.
fn part(text: &str) -> Result<Part, String> {
    static LINES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)^(?:lines?\s+)?(\d{1,6})(?:\s*-\s*(\d{1,6}))?(?:\s*:\s+(\S.*))?$").unwrap());
    let text = text.trim();
    if let Some(found) = LINES.captures(text) {
        let number = |i: usize| found.get(i).and_then(|m| m.as_str().parse::<usize>().ok());
        let first = number(1).unwrap_or(0);
        return Ok(Part {
            lines: Some(number(2).map_or(Lines::One(first), |last| Lines::From([first, last]))),
            words: found.get(3).map(|m| m.as_str().trim().to_string()),
            seconds: None,
        });
    }
    if let Some((Some(from), Some(to))) = text.split_once('-').map(|(from, to)| (seconds(from), seconds(to))) {
        if to > from {
            return Ok(Part { lines: None, words: None, seconds: Some([from, to]) });
        }
    }
    Err(format!(
        "\"{text}\" is not a part. Use lines (4 or 4-9), words of a line (\"4: the exact words\") or a time (12.5s-20s or 1:05-1:20)."
    ))
}

fn seconds(text: &str) -> Option<f64> {
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(\d{1,3}):)?(\d{1,3}):(\d{2}(?:\.\d+)?)$").unwrap());
    static PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(\d+(?:\.\d+)?)s$").unwrap());
    let text = text.trim();
    if let Some(plain) = PLAIN.captures(text) {
        return plain[1].parse().ok();
    }
    let clock = CLOCK.captures(text)?;
    let part = |i: usize| clock.get(i).map_or(Some(0.0), |m| m.as_str().parse::<f64>().ok());
    Some(part(1)? * 3600.0 + part(2)? * 60.0 + part(3)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(args: &[&str]) -> Result<Flags, String> {
        read(&args.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn every_way_to_name_a_part() {
        let lines = |lines| Part { lines: Some(lines), words: None, seconds: None };
        assert_eq!(part("4"), Ok(lines(Lines::One(4))));
        assert_eq!(part("lines 4 - 9"), Ok(lines(Lines::From([4, 9]))));
        assert_eq!(part("7: sorry: one second"), Ok(Part { words: Some("sorry: one second".into()), ..lines(Lines::One(7)) }));
        for (text, from, to) in [("12.5s-20s", 12.5, 20.0), ("1:05-1:20", 65.0, 80.0), ("1:00:00 - 1:00:02.5", 3600.0, 3602.5)] {
            assert_eq!(part(text), Ok(Part { lines: None, words: None, seconds: Some([from, to]) }), "{text}");
        }
        for wrong in ["", "intro", "20s-12s", "1:05", "-4", "4:", "99999999999999999999"] {
            assert!(part(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn flags_make_one_change() {
        let read = flags(&["--cut", "1-3", "--cut=5", "--no-silences", "--captions", "--say", "Shorter start"]).unwrap();
        assert_eq!((read.ask.cut.len(), read.ask.silences, read.ask.captions, read.undo), (2, Some(false), Some(true), None));
        assert_eq!(read.ask.say.as_deref(), Some("Shorter start"));
        assert!(flags(&["--undo", "--zoom"]).unwrap_err().contains("alone"));
        assert!(flags(&["--say", "hello"]).unwrap_err().contains("changes nothing"));
        assert!(flags(&["--cut"]).unwrap_err().contains("--cut needs"));
        assert_eq!(flags(&["--no-music"]).unwrap().ask.music.as_deref(), Some(""));
        assert!(flags(&["--music", "song.mp3"]).unwrap_err().contains("whole path"));
        assert!(flags(&["--save"]).unwrap_err().contains("\"--save\" is not"));
    }

    #[test]
    fn undo_takes_the_last_change_or_the_ones_it_names() {
        for (args, undo) in [
            (&["--undo"][..], Undo::Last),
            (&["--undo", "3"], Undo::Named(vec![(3, 3)])),
            (&["--undo=3"], Undo::Named(vec![(3, 3)])),
            (&["--undo", "2-4"], Undo::Named(vec![(2, 4)])),
            (&["--undo", "2", "--undo", "5"], Undo::Named(vec![(2, 2), (5, 5)])),
            (&["--undo", "--say", "Back as it was"], Undo::Last),
        ] {
            assert_eq!(flags(args).unwrap().undo, Some(undo), "{args:?}");
        }
        assert!(flags(&["--undo", "captions"]).unwrap_err().contains("\"captions\" is not"));
        assert!(flags(&["--undo=4-2"]).unwrap_err().contains("number of a change"));
        assert!(flags(&["--undo", "0"]).is_err());
        assert!(flags(&["--undo", "3", "--undo"]).unwrap_err().contains("each --undo"));
    }
}
