//! DeepSeek's quick model as something to try, in Settings, Advanced: over
//! OpenRouter, with the person's own key. While it is on it decides Do's steps
//! in place of the choice in Settings, Do.
//!
//! The key is only in the system's own store ([`super::vault`]), and in memory
//! while Clipy runs. It never goes to a window of Clipy: the page can save one
//! and remove it, and cannot read it.

use super::vault::{System, Vault};
use super::*;

const ID: &str = "openrouter";
const MAX_KEY: usize = 300;

/// What was read, so that no task waits for the system's store twice.
static KNOWN: Mutex<Option<String>> = parking_lot::const_mutex(None);

fn vault(app: &AppHandle) -> System {
    System::new(app, "do-keys", "Clipy: a key for Do")
}

/// OpenRouter's keys start with this. Another company's key stays here.
fn openrouter_key(typed: &str) -> Option<&str> {
    let key = typed.trim();
    let fits = key.len() <= MAX_KEY && key.bytes().all(|b| b.is_ascii_graphic());
    (fits && key.strip_prefix("sk-or-").is_some_and(|rest| !rest.is_empty())).then_some(key)
}

/// None: there is none, or the system does not hand it out.
pub(super) fn key(app: &AppHandle) -> Option<String> {
    let mut known = KNOWN.lock();
    if known.is_none() {
        let vault = vault(app);
        // Linux's store cannot be asked on a thread of the async runtime.
        *known = std::thread::spawn(move || vault.get(ID)).join().ok().flatten();
    }
    known.clone()
}

/// "Start over as a new user".
pub(crate) fn forget(app: &AppHandle) -> bool {
    let mut known = KNOWN.lock();
    let removed = !settings::load(app).deepseek_key || vault(app).remove(ID).is_ok();
    if removed {
        *known = None;
    }
    removed
}

/// The system can ask the person first, so it never holds up anything else.
async fn on_its_own<T: Send + 'static>(what: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(what).await.map_err(|e| e.to_string())?
}

fn failed(reason: String) -> String {
    t_with("errors.doKeyFailed", &[("reason", reason.as_str())])
}

/// Keeps the key and has DeepSeek decide from now on. What it sends still
/// needs the person's agreement, like every other choice.
#[tauri::command]
pub async fn save_do_deepseek_key(app: AppHandle, key: String) -> Result<ActSettingsDto, String> {
    if running() {
        return Err(t("errors.doRunning"));
    }
    let key = openrouter_key(&key).ok_or_else(|| t("errors.doKeyWrong"))?.to_string();
    on_its_own(move || {
        {
            let mut known = KNOWN.lock();
            vault(&app).put(ID, &key).map_err(failed)?;
            *known = Some(key);
        }
        change_settings(&app, |stored| {
            stored.deepseek_key = true;
            use_it(stored, true);
            Ok(())
        })
    })
    .await
}

#[tauri::command]
pub async fn delete_do_deepseek_key(app: AppHandle) -> Result<ActSettingsDto, String> {
    if running() {
        return Err(t("errors.doRunning"));
    }
    on_its_own(move || {
        {
            let mut known = KNOWN.lock();
            vault(&app).remove(ID).map_err(failed)?;
            *known = None;
        }
        change_settings(&app, |stored| {
            stored.deepseek_key = false;
            use_it(stored, false);
            Ok(())
        })
    })
    .await
}

/// It cannot be on without a key.
pub(super) fn use_it(stored: &mut Stored, on: bool) {
    stored.deepseek = on && stored.deepseek_key;
    if stored.backup == Some(stored.decides()) {
        stored.backup = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_key_of_openrouter_is_taken() {
        assert_eq!(openrouter_key(" sk-or-v1-made-up \n"), Some("sk-or-v1-made-up"));
        for bad in ["", "sk-or-", "sk-ant-made-up", "sk-proj-made-up", "sk-or-v1 made up", "sk-or-v1-ü"] {
            assert_eq!(openrouter_key(bad), None, "{bad:?}");
        }
        assert_eq!(openrouter_key(&format!("sk-or-{}", "a".repeat(MAX_KEY))), None);
    }

    #[test]
    fn it_decides_only_with_a_key_and_gives_the_choice_back() {
        let mut stored = Stored { backup: Some(Brain::Codex), ..Stored::default() };
        use_it(&mut stored, true);
        assert_eq!(stored.decides(), Brain::Claude);
        stored.deepseek_key = true;
        use_it(&mut stored, true);
        assert_eq!((stored.decides(), stored.backup), (Brain::DeepSeek, Some(Brain::Codex)));
        // The one it stands in for can go on after it.
        stored.backup = Some(Brain::Claude);
        use_it(&mut stored, true);
        assert_eq!(stored.backup, Some(Brain::Claude));
        use_it(&mut stored, false);
        assert_eq!((stored.decides(), stored.backup), (Brain::Claude, None));
    }
}
