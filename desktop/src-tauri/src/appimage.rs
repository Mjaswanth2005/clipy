//! What the AppImage has to take from the desktop it runs on.
//!
//! linuxdeploy puts Ubuntu 24.04's libwayland into the AppImage, because GTK
//! links it. The desktop's graphics driver (Mesa's EGL) links it too, on X11
//! as well as on Wayland, and a newer driver needs its own: with the
//! AppImage's copy in its place every window's web process ended at launch
//! with "Could not create default EGL display: EGL_BAD_PARAMETER" (Ubuntu
//! 26.04, 2026-12-28). The library only ever gains functions, so GTK is fine
//! with the desktop's.

use std::path::{Path, PathBuf};

const PRELOAD: &str = "LD_PRELOAD";
const LIBRARIES: [&str; 4] = [
    "libwayland-client.so.0",
    "libwayland-server.so.0",
    "libwayland-cursor.so.0",
    "libwayland-egl.so.1",
];
/// Where distributions keep 64-bit libraries: Debian's and Ubuntu's folder,
/// Fedora's and openSUSE's, then Arch's (32-bit ones on Fedora, so last).
const FOLDERS: [&str; 3] = ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"];

/// Starts Clipy again, once, with the desktop's libwayland loaded before the
/// AppImage's, for this process and the web processes it starts. A library
/// can't be swapped once it is loaded, hence the second start (same process
/// id, same arguments). Call first thing. Does nothing outside an AppImage.
pub fn use_the_desktops_wayland() {
    use std::os::unix::process::CommandExt;
    let Some(app_dir) = std::env::var_os("APPDIR") else { return };
    if !Path::new(&app_dir).join("usr/lib").join(LIBRARIES[0]).exists() {
        return;
    }
    let before = std::env::var(PRELOAD).ok();
    let Some(value) = preload(&FOLDERS.map(PathBuf::from), before) else { return };
    let Ok(clipy) = std::env::current_exe() else { return };
    let error = std::process::Command::new(clipy)
        .args(std::env::args_os().skip(1))
        .env(PRELOAD, value)
        .exec();
    eprintln!("could not start again with the desktop's libwayland: {error}");
}

/// The new `LD_PRELOAD`: the libraries in the first folder that has the
/// client library, before whatever was set. `None` when no folder has it, or
/// when it is already there (the second start).
fn preload(folders: &[PathBuf], before: Option<String>) -> Option<String> {
    let folder = folders.iter().find(|folder| folder.join(LIBRARIES[0]).exists())?;
    let client = folder.join(LIBRARIES[0]).to_string_lossy().into_owned();
    if before.as_deref().is_some_and(|value| value.split(':').any(|path| path == client)) {
        return None;
    }
    let list: Vec<String> = LIBRARIES
        .iter()
        .map(|library| folder.join(library))
        .filter(|path| path.exists())
        .map(|path| path.to_string_lossy().into_owned())
        .chain(before.filter(|value| !value.is_empty()))
        .collect();
    Some(list.join(":"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktops_libraries_come_first() {
        let (empty, desktop) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for library in [LIBRARIES[0], LIBRARIES[3]] {
            std::fs::write(desktop.path().join(library), "").unwrap();
        }
        let folders = [empty.path().to_path_buf(), desktop.path().to_path_buf()];
        let at = |library: &str| desktop.path().join(library).display().to_string();
        let value = format!("{}:{}:/opt/other.so", at(LIBRARIES[0]), at(LIBRARIES[3]));
        assert_eq!(preload(&folders, Some("/opt/other.so".into())), Some(value.clone()));
        assert_eq!(preload(&folders, Some(value)), None, "starts again only once");
        assert_eq!(preload(&folders[..1], None), None, "no libwayland on this desktop");
    }
}
