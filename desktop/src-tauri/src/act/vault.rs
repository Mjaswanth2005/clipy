//! The system's own store for what nobody else may read: the Keychain,
//! Windows' Credential Manager, or the desktop's secret store on Linux.

use tauri::AppHandle;

/// The system's store.
pub(super) trait Vault: Send + Sync {
    fn put(&self, id: &str, secret: &str) -> Result<(), String>;
    fn get(&self, id: &str) -> Option<String>;
    fn remove(&self, id: &str) -> Result<(), String>;
}

pub(super) struct System {
    /// Keeps a test build apart from the real one.
    service: String,
    /// What Linux's own app for passwords calls it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    label: &'static str,
}

impl System {
    pub(super) fn new(app: &AppHandle, name: &str, label: &'static str) -> Self {
        Self {
            service: format!("{}.{name}", app.config().identifier),
            label,
        }
    }
}

#[cfg(target_os = "macos")]
impl Vault for System {
    fn put(&self, id: &str, secret: &str) -> Result<(), String> {
        security_framework::passwords::set_generic_password(&self.service, id, secret.as_bytes())
            .map_err(|e| e.to_string())
    }

    fn get(&self, id: &str) -> Option<String> {
        let bytes = security_framework::passwords::get_generic_password(&self.service, id).ok()?;
        String::from_utf8(bytes).ok()
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        /// errSecItemNotFound
        const NOT_THERE: i32 = -25300;
        match security_framework::passwords::delete_generic_password(&self.service, id) {
            Err(e) if e.code() != NOT_THERE => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}

#[cfg(target_os = "windows")]
impl System {
    fn entry(&self, id: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, id).map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "windows")]
impl Vault for System {
    fn put(&self, id: &str, secret: &str) -> Result<(), String> {
        self.entry(id)?.set_password(secret).map_err(|e| e.to_string())
    }

    fn get(&self, id: &str) -> Option<String> {
        self.entry(id).ok()?.get_password().ok()
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        match self.entry(id)?.delete_credential() {
            Err(keyring::Error::NoEntry) | Ok(()) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(target_os = "linux")]
impl System {
    /// Not on a thread of the async runtime: this waits for the answer.
    fn with<T>(
        &self,
        id: &str,
        act: impl FnOnce(
            &secret_service::blocking::SecretService<'_>,
            std::collections::HashMap<&str, &str>,
        ) -> Result<T, secret_service::Error>,
    ) -> Result<T, String> {
        use secret_service::blocking::SecretService;
        // The answer comes over an encrypted session.
        let service = SecretService::connect(secret_service::EncryptionType::Dh).map_err(|e| e.to_string())?;
        let which = std::collections::HashMap::from([("service", self.service.as_str()), ("login", id)]);
        act(&service, which).map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "linux")]
impl Vault for System {
    fn put(&self, id: &str, secret: &str) -> Result<(), String> {
        self.with(id, |service, which| {
            let collection = service.get_default_collection()?;
            collection.ensure_unlocked().or_else(|_| collection.unlock())?;
            collection
                .create_item(self.label, which, secret.as_bytes(), true, "text/plain")
                .map(drop)
        })
    }

    fn get(&self, id: &str) -> Option<String> {
        let found = self.with(id, |service, which| {
            let found = service.search_items(which)?;
            let Some(item) = found.unlocked.first().or(found.locked.first()) else {
                return Ok(None);
            };
            item.ensure_unlocked().or_else(|_| item.unlock())?;
            item.get_secret().map(Some)
        });
        String::from_utf8(found.ok()??).ok()
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        self.with(id, |service, which| {
            let found = service.search_items(which)?;
            for item in found.unlocked.iter().chain(&found.locked) {
                item.ensure_unlocked().or_else(|_| item.unlock())?;
                item.delete()?;
            }
            Ok(())
        })
    }
}
