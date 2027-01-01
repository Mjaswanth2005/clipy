//! The colours people pick themselves, for the camera background, the camera
//! frame and the pen. One list, so a brand colour is picked once.

use tauri::{AppHandle, Emitter};
use tauri_plugin_store::StoreExt;

use crate::commands::SETTINGS_STORE;

const KEY: &str = "custom_colors";
/// Newest first; the oldest makes room.
const MAX: usize = 6;

/// `#rrggbb` in lower case, the one form the settings and the pages use.
pub(crate) fn is_hex_color(color: &str) -> bool {
    color.len() == 7
        && color.starts_with('#')
        && color[1..].bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn stored(value: Option<serde_json::Value>) -> Vec<String> {
    let mut colors: Vec<String> = Vec::new();
    for color in value.iter().filter_map(|v| v.as_array()).flatten().filter_map(|v| v.as_str()) {
        if is_hex_color(color) && !colors.iter().any(|known| known == color) {
            colors.push(color.to_owned());
        }
    }
    colors.truncate(MAX);
    colors
}

fn with(mut colors: Vec<String>, color: &str) -> Vec<String> {
    colors.retain(|known| known != color);
    colors.insert(0, color.to_owned());
    colors.truncate(MAX);
    colors
}

#[tauri::command]
pub fn get_custom_colors(app: AppHandle) -> Vec<String> {
    stored(app.store(SETTINGS_STORE).ok().and_then(|store| store.get(KEY)))
}

#[tauri::command]
pub fn remember_custom_color(app: AppHandle, color: String) -> Result<(), String> {
    if !is_hex_color(&color) {
        return Err("Unknown color".into());
    }
    let store = app.store(SETTINGS_STORE).map_err(|e| e.to_string())?;
    let colors = with(stored(store.get(KEY)), &color);
    store.set(KEY, serde_json::json!(colors));
    store.save().map_err(|e| e.to_string())?;
    app.emit("custom-colors", colors).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lower_case_six_digit_colours_count() {
        assert!(is_hex_color("#0a1b2c"));
        for bad in ["", "#abc", "0a1b2c", "#0A1B2C", "#0a1b2g", "#0a1b2c3", "#ééé", "red"] {
            assert!(!is_hex_color(bad), "{bad}");
        }
    }

    #[test]
    fn the_newest_colour_leads_and_the_oldest_makes_room() {
        let mut colors = Vec::new();
        for i in 0..8 {
            colors = with(colors, &format!("#00000{i}"));
        }
        assert_eq!(colors.len(), MAX);
        assert_eq!((colors[0].as_str(), colors[5].as_str()), ("#000007", "#000002"));
        // Picked again: it moves to the front, once.
        let again = with(colors, "#000004");
        assert_eq!(again[0], "#000004");
        assert_eq!(again.iter().filter(|c| *c == "#000004").count(), 1);
        assert_eq!(again.len(), MAX);
    }

    #[test]
    fn a_damaged_list_keeps_its_good_colours() {
        let value = serde_json::json!(["#112233", 4, "nope", "#112233", "#445566"]);
        assert_eq!(stored(Some(value)), ["#112233", "#445566"]);
        assert!(stored(Some(serde_json::json!("#112233"))).is_empty());
        assert!(stored(None).is_empty());
    }
}
