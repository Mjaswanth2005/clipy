//! Windows opens "Do you want to turn on Filter Keys?" when Right Shift is
//! held for 8 seconds, and Right Shift is held to talk. While it is, Clipy
//! turns that shortcut off, as Microsoft tells apps that hold Shift to do.
//!
//! - Only the shortcut. Somebody who has Filter Keys on uses them, and nothing
//!   is changed for them until Clipy starts again.
//! - Only for this sign-in: what Windows saves stays as the person chose it,
//!   so signing out always brings the shortcut back. Windows' Settings saves
//!   what is in force, Clipy's change too, when somebody changes Filter Keys
//!   there; that one bit is put right (`lost_to_us`).
//! - It is put back when Clipy quits or the key changes. A small second
//!   process puts it back when Clipy crashes or is killed (`put_back_asked`).
//! - Clipy and Clipy Beta can run together. The one that stays turns the
//!   shortcut off again within a second of the other putting it back.

/// `FKF_FILTERKEYSON` and `FKF_HOTKEYACTIVE` in WinUser.h; the `windows` crate
/// has no `FKF_` constants.
const IN_USE: u32 = 0x1;
const SHORTCUT: u32 = 0x4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Nothing,
    TurnOff,
    PutBack,
}

/// What to do now. `wanted`: a talk key is Right Shift, held to talk. `now`:
/// the flags in force. `saved`: the ones Windows keeps, when they could be
/// read. `ours`: Clipy has the shortcut turned off.
fn next_step(wanted: bool, now: u32, saved: Option<u32>, ours: bool) -> Step {
    if !wanted || now & IN_USE != 0 {
        return if ours { Step::PutBack } else { Step::Nothing };
    }
    // Off now but saved as on: another Clipy turned it off, or an earlier one
    // was ended together with its second process. It is this one's to put back.
    let left_off = !ours && saved.is_some_and(|flags| flags & SHORTCUT != 0);
    if now & SHORTCUT != 0 || left_off {
        Step::TurnOff
    } else {
        Step::Nothing
    }
}

/// Whether the saved flags lost the shortcut through Clipy, not by the person:
/// it was saved as on, Clipy turned it off, and Windows' Settings then saved
/// that along with another change. Settings showed it as off all the while, so
/// to choose that the person has to turn it on there first (`turned_on`).
fn lost_to_us(now: u32, saved: Option<u32>, ours: bool, turned_on: bool) -> bool {
    ours && !turned_on && now & SHORTCUT == 0 && saved.is_some_and(|flags| flags & SHORTCUT == 0)
}

/// The flags that give the person their shortcut back, or `None` when there is
/// nothing to do. Turned off in Windows' settings meanwhile, it stays off.
fn put_back_flags(now: u32, saved: Option<u32>) -> Option<u32> {
    let theirs = saved.is_none_or(|flags| flags & SHORTCUT != 0);
    (now & SHORTCUT == 0 && theirs).then_some(now | SHORTCUT)
}

/// Starts the second process: `<this app> --put-back-filter-keys <process id>`.
const PUT_BACK: &str = "--put-back-filter-keys";

/// The Clipy to wait for, when this process is the second one.
fn waits_for(mut args: impl Iterator<Item = std::ffi::OsString>) -> Option<u32> {
    if args.nth(1)? != PUT_BACK {
        return None;
    }
    args.next()?.to_str()?.parse().ok()
}

#[cfg(target_os = "windows")]
pub(crate) use win::{on_exit, put_back_asked, shortcut_active, sync};

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Registry::{
        RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
    };
    use windows::Win32::UI::Accessibility::FILTERKEYS;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETFILTERKEYS, SPI_SETFILTERKEYS,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    struct State {
        /// Clipy has the shortcut turned off.
        ours: bool,
        /// It was turned on again meanwhile (`lost_to_us`).
        turned_on: bool,
        /// Filter Keys were on at some moment of this run. Holding Right Shift
        /// may be how this person turns them on and off, so it is left alone.
        in_use: bool,
        /// The second process, while the shortcut is Clipy's to put back.
        watcher: Option<Child>,
        /// It could not start. Not tried again in this run.
        unwatched: bool,
        /// Windows refused, and the log says so.
        refused: bool,
        /// Clipy is quitting: the key watcher must not turn it off again.
        quitting: bool,
    }

    static STATE: parking_lot::Mutex<State> = parking_lot::Mutex::new(State {
        ours: false,
        turned_on: false,
        in_use: false,
        watcher: None,
        unwatched: false,
        refused: false,
        quitting: false,
    });

    const SIZE: u32 = std::mem::size_of::<FILTERKEYS>() as u32;

    fn read() -> Option<FILTERKEYS> {
        let mut state = FILTERKEYS { cbSize: SIZE, ..Default::default() };
        // SAFETY: the system fills in the struct, whose size is given twice.
        unsafe {
            SystemParametersInfoW(
                SPI_GETFILTERKEYS,
                SIZE,
                Some(std::ptr::from_mut(&mut state).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .ok()
        .map(|()| state)
    }

    /// Everything but the flags goes back as it was read. The 0 at the end
    /// keeps it out of the person's saved settings.
    fn write(mut state: FILTERKEYS, flags: u32) -> windows::core::Result<()> {
        state.dwFlags = flags;
        // SAFETY: the struct outlives the call, and its size is given twice.
        unsafe {
            SystemParametersInfoW(
                SPI_SETFILTERKEYS,
                SIZE,
                Some(std::ptr::from_mut(&mut state).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
    }

    const SAVED_IN: PCWSTR = w!("Control Panel\\Accessibility\\Keyboard Response");

    /// The flags Windows saves for this person: a number, written as text.
    fn saved_flags() -> Option<u32> {
        let mut text = [0u16; 16];
        let mut bytes = std::mem::size_of_val(&text) as u32;
        // SAFETY: `bytes` is the buffer's size; the call ends the text in NUL.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                SAVED_IN,
                w!("Flags"),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;
        let length = text.iter().position(|unit| *unit == 0)?;
        String::from_utf16(&text[..length]).ok()?.trim().parse().ok()
    }

    fn save_flags(flags: u32) {
        let text = HSTRING::from(flags.to_string());
        // The size counts the NUL that ends every HSTRING.
        let bytes = (text.len() + 1) * std::mem::size_of::<u16>();
        // SAFETY: `text` outlives the call, and `bytes` is its size.
        let saved = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                SAVED_IN,
                w!("Flags"),
                REG_SZ.0,
                Some(text.as_ptr().cast()),
                bytes as u32,
            )
        };
        if let Err(err) = saved.ok() {
            tracing::warn!("the saved Filter Keys shortcut was not put right: {err}");
        }
    }

    /// Whether holding Right Shift for 8 seconds opens Filter Keys now.
    pub(crate) fn shortcut_active() -> bool {
        read().is_some_and(|state| state.dwFlags & SHORTCUT != 0)
    }

    /// Turns the shortcut off, or gives it back. The key watcher calls this
    /// every second, so a change in Windows' settings is seen too.
    pub(crate) fn sync(wanted: bool) {
        let mut state = STATE.lock();
        if state.quitting || (!wanted && !state.ours) {
            return;
        }
        let Some(now) = read() else { return };
        let flags = now.dwFlags;
        state.in_use |= flags & IN_USE != 0;
        state.turned_on |= state.ours && flags & SHORTCUT != 0;
        // On, it is simply turned off. Off, the saved one says whose it is.
        let mut saved = if flags & SHORTCUT == 0 { saved_flags() } else { None };
        if lost_to_us(flags, saved, state.ours, state.turned_on) {
            saved = saved.map(|flags| flags | SHORTCUT);
            saved.into_iter().for_each(save_flags);
        }
        match next_step(wanted && !state.in_use, flags, saved, state.ours) {
            Step::Nothing => {}
            Step::TurnOff => {
                // First, so that no moment is left where a crash keeps it off.
                if state.watcher.is_none() && !state.unwatched {
                    state.watcher = start_watching();
                    state.unwatched = state.watcher.is_none();
                }
                // Read again: starting a process takes a moment.
                let Some(now) = read() else { return };
                match write(now, now.dwFlags & !SHORTCUT) {
                    Ok(()) => state.ours = true,
                    Err(err) if !state.refused => {
                        state.refused = true;
                        tracing::warn!("Windows kept the Filter Keys shortcut on: {err}");
                    }
                    Err(_) => {}
                }
            }
            Step::PutBack => {
                put_back();
                state.ours = false;
                state.turned_on = false;
                // From here on another app may turn the shortcut off, a game
                // say, and that is not Clipy's to undo when it ends.
                if let Some(mut watcher) = state.watcher.take() {
                    let _ = watcher.kill();
                }
            }
        }
    }

    fn put_back() {
        let Some(now) = read() else { return };
        if let Some(flags) = put_back_flags(now.dwFlags, saved_flags()) {
            let _ = write(now, flags);
        }
    }

    pub(crate) fn on_exit() {
        let mut state = STATE.lock();
        state.quitting = true;
        if std::mem::take(&mut state.ours) {
            put_back();
        }
    }

    /// When it cannot start, a quit still puts the shortcut back, and so does
    /// signing out.
    fn start_watching() -> Option<Child> {
        std::env::current_exe()
            .and_then(|exe| {
                Command::new(exe)
                    .args([PUT_BACK, &std::process::id().to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
            })
            .inspect_err(|err| {
                tracing::warn!("nothing watches the Filter Keys shortcut: {:?}", err.kind());
            })
            .ok()
    }

    /// In the second process: waits for Clipy to end, however it does, puts
    /// the shortcut back and returns true. False in Clipy itself.
    pub(crate) fn put_back_asked() -> bool {
        let Some(clipy) = waits_for(std::env::args_os()) else { return false };
        // SAFETY: the handle is this function's own and is closed once.
        unsafe {
            // Refused when Clipy has already ended.
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, clipy) {
                WaitForSingleObject(process, INFINITE);
                let _ = CloseHandle(process);
            }
        }
        put_back();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows' own default: available, shortcut, and its message and sounds.
    const DEFAULT: u32 = 126;
    const OFF: u32 = DEFAULT & !SHORTCUT;

    #[test]
    fn the_shortcut_is_off_while_right_shift_talks_and_back_after() {
        assert_eq!(next_step(true, DEFAULT, None, false), Step::TurnOff);
        assert_eq!(next_step(true, OFF, None, true), Step::Nothing);
        assert_eq!(next_step(false, OFF, None, true), Step::PutBack);
        assert_eq!(put_back_flags(OFF, Some(DEFAULT)), Some(DEFAULT));
        assert_eq!(next_step(false, DEFAULT, None, false), Step::Nothing);
    }

    #[test]
    fn filter_keys_in_use_are_left_alone() {
        assert_eq!(next_step(true, DEFAULT | IN_USE, None, false), Step::Nothing);
        // Turned on in Windows' settings while Clipy runs.
        assert_eq!(next_step(true, OFF | IN_USE, None, true), Step::PutBack);
    }

    #[test]
    fn a_shortcut_the_person_turned_off_stays_off() {
        assert_eq!(next_step(true, OFF, Some(OFF), false), Step::Nothing);
        assert_eq!(put_back_flags(OFF, Some(OFF)), None);
    }

    #[test]
    fn a_change_in_windows_settings_does_not_lose_the_shortcut() {
        // Settings read the flags in force, turned Filter Keys on and saved.
        let theirs = OFF | IN_USE;
        assert!(lost_to_us(theirs, Some(theirs), true, false));
        let repaired = Some(theirs | SHORTCUT);
        assert_eq!(next_step(false, theirs, repaired, true), Step::PutBack);
        assert_eq!(put_back_flags(theirs, repaired), Some(DEFAULT | IN_USE));

        assert!(!lost_to_us(OFF, Some(DEFAULT), true, false), "nothing was saved meanwhile");
        assert!(!lost_to_us(OFF, Some(OFF), true, true), "turned on there, then off");
        assert!(!lost_to_us(OFF, Some(OFF), false, false), "not Clipy's");
        assert!(!lost_to_us(OFF, None, true, false), "what is saved could not be read");
    }

    #[test]
    fn a_shortcut_another_clipy_left_off_is_put_back_by_this_one() {
        assert_eq!(next_step(true, OFF, Some(DEFAULT), false), Step::TurnOff);
        // The other one quit and put it back.
        assert_eq!(next_step(true, DEFAULT, None, true), Step::TurnOff);
    }

    #[test]
    fn putting_back_changes_nothing_else_and_happens_once() {
        assert_eq!(put_back_flags(DEFAULT, Some(DEFAULT)), None);
        assert_eq!(put_back_flags(0, None), Some(SHORTCUT), "what is saved could not be read");
    }

    #[test]
    fn only_the_second_process_waits() {
        let of = |args: &[&str]| waits_for(args.iter().map(std::ffi::OsString::from));
        assert_eq!(of(&["clipy.exe", PUT_BACK, "4242"]), Some(4242));
        assert_eq!(of(&["clipy.exe", PUT_BACK]), None);
        assert_eq!(of(&["clipy.exe", PUT_BACK, "x"]), None);
        assert_eq!(of(&["clipy.exe", "clipy://open"]), None);
        assert_eq!(of(&["clipy.exe"]), None);
    }
}
