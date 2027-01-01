//! This app as a command: `<this app> edit <recording> <flags>` asks the
//! running app over the agent bridge and prints what it says. It lets any
//! agent with a shell take part in an edit without installing anything.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::agent_bridge::DISCOVERY_FILE;
use crate::edition::APP_NAME;

const WORD: &str = "edit";

/// What stands behind the app's name when it is this command.
pub(crate) fn asked(args: impl IntoIterator<Item = OsString>) -> Option<Vec<String>> {
    let mut args = args.into_iter().skip(1);
    // One word alone could be a file that somebody opens with the app.
    (args.next()? == WORD).then(|| args.map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>()).filter(|rest| !rest.is_empty())
}

/// How to run this command. An AppImage runs from a folder that changes.
pub(super) fn program() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(image) = std::env::var_os("APPIMAGE").filter(|_| std::env::var_os("APPDIR").is_some()) {
        return Ok(image.into());
    }
    std::env::current_exe().context("find this app")
}

/// Returns the exit code. `identifier` names the folder of the app's data.
pub(crate) fn run(args: &[String], identifier: &str) -> i32 {
    let answer = dirs::data_dir().context("find the app's folder").and_then(|data| ask(&data.join(identifier), args));
    // Nobody may be listening any more.
    match answer {
        Ok(text) => {
            let _ = writeln!(std::io::stdout(), "{text}");
            0
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "error: {error:#}");
            1
        }
    }
}

fn ask(data_dir: &Path, args: &[String]) -> Result<String> {
    let closed = || format!("{APP_NAME} is not open. Open it and run this again.");
    let discovery: Value = std::fs::read(data_dir.join(DISCOVERY_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .with_context(closed)?;
    let address = discovery["socketPath"].as_str().with_context(closed)?;
    let mut stream = connect(address).map_err(|error| {
        // An agent in a sandbox can read the file and still not reach the app.
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            anyhow::anyhow!("Something keeps this command from reaching {APP_NAME}, like your sandbox. Run it again outside the sandbox.")
        } else {
            anyhow::anyhow!(closed())
        }
    })?;
    let path = std::path::absolute(&args[0]).context("read the recording's path")?;
    let request = json!({"token": discovery["token"], "cmd": "edit_live", "path": path, "args": args[1..]});
    stream.write_all(format!("{request}\n").as_bytes()).context("ask the app")?;
    answer(stream)
}

#[cfg(unix)]
fn connect(address: &str) -> std::io::Result<impl Read + Write> {
    std::os::unix::net::UnixStream::connect(address)
}

/// A pipe opens like a file.
#[cfg(windows)]
fn connect(address: &str) -> std::io::Result<impl Read + Write> {
    std::fs::OpenOptions::new().read(true).write(true).open(address)
}

fn answer(stream: impl Read) -> Result<String> {
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).context("hear from the app")?;
    let answer: Value = serde_json::from_str(&line).context("The app closed before it answered")?;
    if answer["ok"] == true {
        return Ok(answer["data"]["text"].as_str().unwrap_or_default().to_string());
    }
    bail!("{}", answer["error"]["message"].as_str().unwrap_or("The app could not do that."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_edit_and_a_recording_is_the_command() {
        let asked = |args: &[&str]| asked(args.iter().map(OsString::from));
        assert_eq!(asked(&["clipy", "edit", "/r", "--zoom"]), Some(vec!["/r".to_string(), "--zoom".into()]));
        for other in [&["clipy"][..], &["clipy", "edit"], &["clipy", "clipy://local/1"], &["clipy", "/home/me/edit", "x"]] {
            assert_eq!(asked(other), None, "{other:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn asks_the_app_that_wrote_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let args = ["/recordings/1".to_string(), "--zoom".into()];
        assert!(ask(dir.path(), &args).unwrap_err().to_string().contains("is not open"));
        let socket = dir.path().join("s");
        let discovery = json!({"socketPath": socket, "token": "secret"});
        std::fs::write(dir.path().join(DISCOVERY_FILE), discovery.to_string()).unwrap();
        assert!(ask(dir.path(), &args).unwrap_err().to_string().contains("is not open"), "a file that a crash left");

        let app = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let app = std::thread::spawn(move || {
            [r#"{"ok":true,"data":{"text":"Done."}}"#, r#"{"ok":false,"error":{"code":"edit_failed","message":"No lines 9."}}"#].map(|say| {
                let (mut stream, _) = app.accept().unwrap();
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
                writeln!(stream, "{say}").unwrap();
                serde_json::from_str::<Value>(&line).unwrap()
            })
        });
        assert_eq!(ask(dir.path(), &args).unwrap(), "Done.");
        assert_eq!(ask(dir.path(), &args).unwrap_err().to_string(), "No lines 9.");
        let heard = app.join().unwrap();
        assert_eq!(heard[0], json!({"token": "secret", "cmd": "edit_live", "path": "/recordings/1", "args": ["--zoom"]}));
    }
}
