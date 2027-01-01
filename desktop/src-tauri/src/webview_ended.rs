//! The page process behind a window ended.
//!
//! Every window's page runs in a process of the system's web view (WebKit on
//! macOS and Linux, WebView2 on Windows). When that process crashes or is
//! stopped for memory, Clipy itself keeps running with a blank or frozen
//! window: no panic, no native crash report, and no page left to say
//! anything. The system tells the app, and this reports it and loads the page
//! again.
//!
//! The popover is the one it happens to: it is made once at launch, sits
//! hidden for days, and is only shown and hidden after that, so nothing else
//! would ever replace its page. WebKit reloads such a page by itself only when
//! the app does not answer the notification, and wry always answers it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{
    plugin::{Builder, TauriPlugin},
    AppHandle, Manager, Runtime,
};

/// A page that ends this often within `RELOAD_WINDOW` is left alone until the
/// person opens its window: whatever ends it would end it again.
const MAX_RELOADS: usize = 3;
const RELOAD_WINDOW: Duration = Duration::from_secs(60);

/// Told that the page ended; the word says how.
type OnEnded = Arc<dyn Fn(&'static str) + Send + Sync>;

static PAGES: Mutex<Option<HashMap<String, Page>>> = Mutex::new(None);

/// One window's page, by the window's label.
struct Page {
    loaded_at: Instant,
    reloads: Vec<Instant>,
    /// Ended, and not loaded again.
    dead: bool,
}

impl Page {
    fn new(now: Instant) -> Self {
        Self {
            loaded_at: now,
            reloads: Vec::new(),
            dead: false,
        }
    }

    /// Whether to load the page again now that it ended.
    fn ended(&mut self, now: Instant) -> bool {
        self.reloads
            .retain(|at| now.duration_since(*at) < RELOAD_WINDOW);
        self.dead = self.reloads.len() >= MAX_RELOADS;
        if !self.dead {
            self.reloads.push(now);
            self.loaded_at = now;
        }
        !self.dead
    }

    /// Whether to load the page again now that its window is opened.
    fn opened(&mut self, now: Instant) -> bool {
        let reload = std::mem::take(&mut self.dead);
        if reload {
            self.loaded_at = now;
        }
        reload
    }
}

fn with_page<T>(label: &str, act: impl FnOnce(&mut Page) -> T) -> T {
    let mut pages = PAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    act(pages
        .get_or_insert_with(HashMap::new)
        .entry(label.to_owned())
        .or_insert_with(|| Page::new(Instant::now())))
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("webview-ended")
        .on_webview_ready(|webview| {
            let label = webview.label().to_owned();
            // A label is used again when its window is closed and reopened.
            with_page(&label, |page| *page = Page::new(Instant::now()));
            let app = webview.app_handle().clone();
            let on_ended: OnEnded = Arc::new(move |how| ended(&app, &label, how));
            if let Err(err) = webview.with_webview(move |platform| imp::watch(platform, on_ended)) {
                tracing::warn!("webview crash watch failed: {err}");
            }
        })
        .build()
}

/// The window is about to be shown: if its page was given up on, try again.
pub(crate) fn window_opened<R: Runtime>(app: &AppHandle<R>, label: &str) {
    if with_page(label, |page| page.opened(Instant::now())) {
        reload(app, label);
    }
}

/// `how` is a fixed word from the system, never page content.
fn ended<R: Runtime>(app: &AppHandle<R>, label: &str, how: &'static str) {
    // A page that stopped answering may still come back, and without the
    // browser process there is no view left to load anything in.
    let gone = !matches!(how, "unresponsive" | "browser");
    let (minutes, again) = with_page(label, |page| {
        let now = Instant::now();
        let minutes = now.duration_since(page.loaded_at).as_secs() / 60;
        (minutes, gone && page.ended(now))
    });
    let window = window_kind(label).to_owned();
    tracing::warn!(window = %window, how, minutes, reloading = again, "webview process ended");
    let (app, label) = (app.clone(), label.to_owned());
    // Called on the main thread from inside the web view's own callback. The
    // reload is queued behind it instead of running within it, and the main
    // thread must not wait for the network: a crash is delivered where it is
    // captured (`crash_outbox`).
    let _ = std::thread::Builder::new()
        .name("clipy-webview-ended".into())
        .spawn(move || {
            if again {
                reload(&app, &label);
            }
        });
}

fn reload<R: Runtime>(app: &AppHandle<R>, label: &str) {
    // Closed in the meantime: nothing to load.
    let Some(window) = app.get_webview_window(label) else {
        return;
    };
    if let Err(err) = window.reload() {
        tracing::warn!("webview reload failed: {err}");
    }
}

/// Which window it is, without what it shows: `viewer-<recording id>` and
/// `#viewer?id=<recording id>` are both `viewer`.
pub(crate) fn window_kind(window: &str) -> &str {
    let name = window.trim_start_matches('#');
    let name = name.split(['?', '/', '&', '=']).next().unwrap_or_default();
    for numbered in ["viewer", "window-select"] {
        if name.starts_with(numbered) {
            return numbered;
        }
    }
    if name.is_empty() {
        "main"
    } else {
        name
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use gtk::glib;
    use gtk::prelude::ObjectExt;

    /// `with_webview` runs this on the GTK main thread.
    pub(super) fn watch(platform: tauri::webview::PlatformWebview, on_ended: super::OnEnded) {
        platform
            .inner()
            .connect_local("web-process-terminated", false, move |values| {
                let reason = values
                    .get(1)
                    .and_then(glib::EnumValue::from_value)
                    .map(|(_, reason)| reason.nick().to_owned());
                let how = match reason.as_deref() {
                    Some("crashed") => "crashed",
                    Some("exceeded-memory-limit") => "exceeded memory limit",
                    // Clipy stopped it itself.
                    Some("terminated-by-api") => return None,
                    _ => "ended",
                };
                on_ended(how);
                None
            });
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::ProcessFailedEventHandler;

    pub(super) fn watch(platform: tauri::webview::PlatformWebview, on_ended: super::OnEnded) {
        // SAFETY: COM calls on the live controller Tauri owns; `with_webview`
        // runs this on the thread that created it.
        let watched = unsafe {
            platform.controller().CoreWebView2().and_then(|core| {
                let mut token = 0i64;
                core.add_ProcessFailed(
                    &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                        if let Some(args) = args {
                            args.ProcessFailedKind(&mut kind)?;
                        }
                        // WebView2 restarts the others (GPU, audio) by itself.
                        let how = match kind {
                            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => "browser",
                            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => "render",
                            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
                                "unresponsive"
                            }
                            other => {
                                tracing::warn!("webview helper process ended: kind {}", other.0);
                                return Ok(());
                            }
                        };
                        on_ended(how);
                        Ok(())
                    })),
                    &mut token,
                )
            })
        };
        if let Err(err) = watched {
            tracing::warn!("webview crash watch failed: {err}");
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::runtime::{AnyObject, Imp, Sel};
    use objc2::{ffi, msg_send, sel};
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Who to tell about a WKWebView, by its address.
    static WATCHED: Mutex<Option<HashMap<usize, super::OnEnded>>> = Mutex::new(None);

    /// wry's navigation delegate already answers
    /// `webViewWebContentProcessDidTerminate:` and does nothing there unless a
    /// handler was given when the view was made, which Tauri 2.10 has no way
    /// to do. So that one method is replaced on wry's class.
    pub(super) fn watch(platform: tauri::webview::PlatformWebview, on_ended: super::OnEnded) {
        let view = platform.inner().cast::<AnyObject>();
        WATCHED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(view as usize, on_ended);
        // SAFETY: `with_webview` runs this on the main thread with a live
        // WKWebView. The new method has the signature of the one it replaces
        // (void, one object), and is only put where that one exists.
        unsafe {
            let delegate: *mut AnyObject = msg_send![view, navigationDelegate];
            let Some(delegate) = delegate.as_ref() else {
                return;
            };
            let class = delegate.class();
            let method = sel!(webViewWebContentProcessDidTerminate:);
            if class.instance_method(method).is_none() {
                return;
            }
            let ended: extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) = ended;
            ffi::class_replaceMethod(
                (class as *const objc2::runtime::AnyClass).cast_mut(),
                method,
                std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject), Imp>(
                    ended,
                ),
                c"v@:@".as_ptr(),
            );
        }
    }

    extern "C-unwind" fn ended(_: *mut AnyObject, _: Sel, view: *mut AnyObject) {
        let on_ended = WATCHED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(|watched| watched.get(&(view as usize)).cloned());
        if let Some(on_ended) = on_ended {
            on_ended("ended");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{window_kind, Page, MAX_RELOADS, RELOAD_WINDOW};
    use std::time::{Duration, Instant};

    #[test]
    fn a_page_that_ends_is_loaded_again() {
        let start = Instant::now();
        let mut page = Page::new(start);
        // Days apart: every one is answered with a reload.
        for day in 1..10 {
            assert!(page.ended(start + Duration::from_secs(day * 86_400)));
        }
        assert!(!page.opened(start + Duration::from_secs(900_000)));
    }

    #[test]
    fn a_page_that_keeps_ending_waits_for_its_window_to_be_opened() {
        let now = Instant::now();
        let mut page = Page::new(now);
        for _ in 0..MAX_RELOADS {
            assert!(page.ended(now));
        }
        assert!(!page.ended(now), "no endless reloading");
        assert!(page.opened(now), "opening the window tries again");
        assert!(!page.opened(now), "once for each time it ended");
        assert!(!page.ended(now));
        assert!(page.ended(now + RELOAD_WINDOW));
        assert!(!page.opened(now + RELOAD_WINDOW));
    }

    #[test]
    fn a_recordings_id_is_not_part_of_the_windows_name() {
        for (window, kind) in [
            ("main", "main"),
            ("", "main"),
            ("recording-hint", "recording-hint"),
            ("#dictation-pill", "dictation-pill"),
            ("#settings/transcription", "settings"),
            ("viewer-abcdefgh", "viewer"),
            ("#viewer?id=abcdefgh&auto=1", "viewer"),
            ("#studio?publicId=abcdefgh", "studio"),
            ("#library?id=abcdefgh", "library"),
            ("window-select-2", "window-select"),
        ] {
            assert_eq!(window_kind(window), kind);
        }
    }
}
