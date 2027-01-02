//! Commands that only the desktop app has, because a browser saves files itself. Contract:
//! `docs/V100_W2_CONTRACT.md`.

use openhighway_workspace::export_text;

use crate::workspace::{Answer, answer};

/// Saves a text where the user has chosen in the dialog of the system. Answers when it is there, so that the UI
/// can tell the path.
#[tauri::command(rename_all = "snake_case")]
pub async fn save_exported_text(path: String, content: String) -> Answer<()> {
    // The disk may be slow, or the system may ask the user for permission first.
    let save = tauri::async_runtime::spawn_blocking(move || export_text(&path, &content));
    answer(save.await.map_err(|e| e.to_string())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// The UI passes `{ path, content }`.
    #[test]
    fn texts_are_saved_where_the_user_wants() {
        let name = format!("openhighway-desktop-export-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let window = window(&root, tauri::generate_handler![save_exported_text]);
        let save = |path: &str, content: &str| {
            let args = json!({ "path": path, "content": content });
            invoke(&window, "save_exported_text", args)
        };
        let file = root.join("exports/new/project.json");
        let path = file.to_str().unwrap();
        // The directory is new, and the second one replaces the first one.
        for content in ["{\"name\": \"Verstärker µA741\"}\n", "{}"] {
            assert_eq!(save(path, content), Ok(Value::Null));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), content);
        }
        let entries = std::fs::read_dir(file.parent().unwrap()).unwrap();
        assert_eq!(entries.count(), 1);

        for (path, expected) in [
            ("", "is required"),
            ("  ", "is required"),
            ("project.json", "is not an absolute path"),
            (root.to_str().unwrap(), "is a directory"),
        ] {
            let error = save(path, "{}").unwrap_err();
            let error = error.as_str().unwrap();
            assert!(error.contains(expected), "{error}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
