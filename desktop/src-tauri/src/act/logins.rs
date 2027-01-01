//! Logins a person saves for their test scripts ("Sign in as admin"), in
//! Settings, Do. `clipy_local_act::logins` says where one may be typed.
//!
//! A file on this computer has the names, places and usernames. The password
//! is only in the system's own store: the Keychain, Windows' Credential
//! Manager, or the desktop's secret store on Linux. There it stands together
//! with its place and username, so that nobody sends it to another site by
//! changing the file. It never goes to a window of Clipy: this page can save
//! one and delete one, and cannot read one.

use std::sync::Arc;

use clipy_local_act::{login_place, Login, LoginStore, Logins, Secret};
use serde::Deserialize;

use super::vault::{System, Vault};
use super::*;

const FILE: &str = "do-logins.json";
const MAX_LOGINS: usize = 100;
const MAX_NAME: usize = 60;
const MAX_TEXT: usize = 500;

/// One at a time: each change reads the file and writes it anew.
static CHANGING: Mutex<()> = parking_lot::const_mutex(());

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLogin {
    id: String,
    name: String,
    place: String,
    username: String,
}

/// What the system's store keeps for one.
#[derive(Serialize, Deserialize)]
struct Kept {
    place: String,
    username: String,
    password: String,
}

struct Store<V> {
    file: PathBuf,
    vault: V,
}

impl<V: Vault> Store<V> {
    /// Err: there is a file, and it cannot be read.
    fn read(&self) -> Result<Vec<SavedLogin>, String> {
        match crate::keychain::load(&self.file).map_err(|e| e.to_string())? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
            None => Ok(Vec::new()),
        }
    }

    fn write(&self, logins: &[SavedLogin]) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(logins).map_err(|e| e.to_string())?;
        let next = self.file.with_extension("json.tmp");
        crate::keychain::save(&next, &bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&next, &self.file).map_err(|e| e.to_string())
    }

    fn save(&self, name: &str, place: &str, username: &str, password: &str) -> Result<Vec<SavedLogin>, String> {
        let failed = |reason: String| t_with("errors.doLoginFailed", &[("reason", reason.as_str())]);
        let (name, username) = (name.trim(), username.trim());
        let fits = |text: &str, most: usize| {
            !text.is_empty() && text.chars().count() <= most && !text.contains(char::is_control)
        };
        if !fits(name, MAX_NAME) || !name.contains(char::is_alphanumeric) || name.contains(['"', '“', '”']) {
            return Err(t("errors.doLoginName"));
        }
        let place = login_place(place).ok_or_else(|| t("errors.doLoginPlace"))?;
        if !fits(username, MAX_TEXT) || !fits(password, MAX_TEXT) {
            return Err(t("errors.doLoginEmpty"));
        }
        let _changing = CHANGING.lock();
        let mut logins = self.read().map_err(failed)?;
        // The same name for the same place is that login, with what is new.
        let same = |l: &SavedLogin| l.place == place && l.name.to_lowercase() == name.to_lowercase();
        let old = logins.iter().position(same);
        if old.is_none() && logins.len() >= MAX_LOGINS {
            return Err(failed(format!("{MAX_LOGINS} logins")));
        }
        let login = SavedLogin {
            id: old.map_or_else(|| uuid::Uuid::new_v4().to_string(), |at| logins[at].id.clone()),
            name: name.to_string(),
            place: place.clone(),
            username: username.to_string(),
        };
        let kept = Kept {
            place,
            username: login.username.clone(),
            password: password.to_string(),
        };
        let kept = serde_json::to_string(&kept).map_err(|e| failed(e.to_string()))?;
        self.vault.put(&login.id, &kept).map_err(failed)?;
        let id = login.id.clone();
        match old {
            Some(at) => logins[at] = login,
            None => logins.push(login),
        }
        if let Err(reason) = self.write(&logins) {
            if old.is_none() {
                let _ = self.vault.remove(&id);
            }
            return Err(failed(reason));
        }
        Ok(logins)
    }

    fn delete(&self, id: &str) -> Result<Vec<SavedLogin>, String> {
        let failed = |reason: String| t_with("errors.doLoginFailed", &[("reason", reason.as_str())]);
        let _changing = CHANGING.lock();
        let mut logins = self.read().map_err(failed)?;
        if let Some(at) = logins.iter().position(|l| l.id == id) {
            // First: a password without its line could not be deleted here.
            self.vault.remove(id).map_err(failed)?;
            logins.remove(at);
            self.write(&logins).map_err(failed)?;
        }
        Ok(logins)
    }

    fn delete_all(&self) -> bool {
        let Ok(logins) = self.read() else {
            return false;
        };
        logins.iter().all(|l| self.delete(&l.id).is_ok())
    }
}

impl<V: Vault> LoginStore for Store<V> {
    fn logins(&self) -> Vec<Login> {
        let logins = self.read().unwrap_or_default().into_iter();
        let login = |l: SavedLogin| Login {
            name: l.name,
            place: l.place,
            username: l.username,
        };
        logins.map(login).collect()
    }

    fn password(&self, login: &Login) -> Option<Secret> {
        let logins = self.read().ok()?;
        let line = logins
            .iter()
            .find(|l| l.name == login.name && l.place == login.place && l.username == login.username)?;
        let kept: Kept = serde_json::from_str(&self.vault.get(&line.id)?).ok()?;
        // The file can be changed by anything on this computer, this cannot.
        let same = kept.place == login.place && kept.username == login.username;
        same.then(|| Secret::new(kept.password))
    }
}

fn store(app: &AppHandle) -> Option<Store<System>> {
    Some(Store {
        file: app.path().app_data_dir().ok()?.join(FILE),
        vault: System::new(app, "do-logins", "Clipy: a login for test scripts"),
    })
}

/// For a run of a script. Reads nothing yet.
pub(super) fn for_scripts(app: &AppHandle) -> Option<Logins> {
    Some(Logins(Arc::new(store(app)?)))
}

pub(super) fn names(app: &AppHandle) -> Vec<String> {
    let logins = store(app).and_then(|s| s.read().ok()).unwrap_or_default();
    logins.into_iter().map(|l| l.name).collect()
}

/// None: they cannot be read.
pub(super) fn usernames(app: &AppHandle) -> Option<Vec<String>> {
    let logins = store(app)?.read().ok()?;
    Some(logins.into_iter().map(|l| l.username).collect())
}

/// "Start over as a new user".
pub(crate) fn forget(app: &AppHandle) -> bool {
    store(app).is_none_or(|store| store.delete_all())
}

/// The system can ask the person first, so it never holds up anything else.
async fn change(
    app: AppHandle,
    what: impl FnOnce(&Store<System>) -> Result<Vec<SavedLogin>, String> + Send + 'static,
) -> Result<Vec<SavedLogin>, String> {
    let store = store(&app).ok_or_else(|| t_with("errors.doLoginFailed", &[("reason", "no folder")]))?;
    tauri::async_runtime::spawn_blocking(move || what(&store))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_do_logins(app: AppHandle) -> Result<Vec<SavedLogin>, String> {
    change(app, |store| {
        store.read().map_err(|reason| t_with("errors.doLoginFailed", &[("reason", reason.as_str())]))
    })
    .await
}

#[tauri::command]
pub async fn save_do_login(
    app: AppHandle,
    name: String,
    place: String,
    username: String,
    password: String,
) -> Result<Vec<SavedLogin>, String> {
    change(app, move |store| store.save(&name, &place, &username, &password)).await
}

#[tauri::command]
pub async fn delete_do_login(app: AppHandle, id: String) -> Result<Vec<SavedLogin>, String> {
    change(app, move |store| store.delete(&id)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Made(Mutex<HashMap<String, String>>);

    impl Vault for Made {
        fn put(&self, id: &str, secret: &str) -> Result<(), String> {
            self.0.lock().insert(id.into(), secret.into());
            Ok(())
        }
        fn get(&self, id: &str) -> Option<String> {
            self.0.lock().get(id).cloned()
        }
        fn remove(&self, id: &str) -> Result<(), String> {
            self.0.lock().remove(id);
            Ok(())
        }
    }

    fn made() -> (tempfile::TempDir, Store<Made>) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        (dir, Store { file, vault: Made::default() })
    }

    fn password(store: &Store<Made>, name: &str) -> Option<Secret> {
        let login = store.logins().into_iter().find(|l| l.name == name)?;
        store.password(&login)
    }

    #[test]
    fn a_password_is_only_in_the_systems_store() {
        let (_dir, store) = made();
        store.save(" Admin ", "https://www.shop.example.com/login", "ada@example.com", "correct-Horse-9!").unwrap();
        let file = std::fs::read_to_string(&store.file).unwrap();
        assert!(!file.contains("correct-Horse-9!"));
        let all = store.logins();
        assert_eq!((all[0].name.as_str(), all[0].place.as_str()), ("Admin", "https://shop.example.com"));
        assert_eq!(password(&store, "Admin"), Some(Secret::new("correct-Horse-9!")));
        // Saved again it is the same login, and on another site one more.
        store.save("admin", "shop.example.com", "ada@example.com", "new-Horse-9!").unwrap();
        assert_eq!(store.logins().len(), 1);
        assert_eq!(password(&store, "admin"), Some(Secret::new("new-Horse-9!")));
        store.save("admin", "localhost:3000", "ada", "x").unwrap();
        assert_eq!(store.logins().len(), 2);
        assert!(store.delete_all() && store.vault.0.lock().is_empty() && store.logins().is_empty());
    }

    /// Another program sends a login to its own site in the file.
    #[test]
    fn a_changed_file_gets_no_password() {
        let (_dir, store) = made();
        store.save("admin", "shop.example.com", "ada", "correct-Horse-9!").unwrap();
        let file = std::fs::read_to_string(&store.file).unwrap();
        std::fs::write(&store.file, file.replace("shop.example.com", "evil.example")).unwrap();
        assert_eq!(store.logins()[0].place, "https://evil.example");
        assert_eq!(password(&store, "admin"), None);
    }

    #[test]
    fn what_cannot_be_saved() {
        let (_dir, store) = made();
        for (name, place, username, password) in [
            ("", "shop.example.com", "ada", "x"),
            ("a \"b\"", "shop.example.com", "ada", "x"),
            ("admin", "Google Chrome", "ada", "x"),
            ("admin", "", "ada", "x"),
            ("admin", "shop.example.com", "", "x"),
            ("admin", "shop.example.com", "ada", ""),
            ("admin", "shop.example.com", "ada", "two\nlines"),
        ] {
            assert!(store.save(name, place, username, password).is_err(), "{name} {place}");
        }
        assert!(store.logins().is_empty());
    }
}
