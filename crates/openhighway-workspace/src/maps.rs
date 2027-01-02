//! Settings of projects that are maps, such as `extra_json`.

use openhighway_core::ProjectManifest;
use serde_json::{Map, Value};

/// Names and values of a setting. They are empty if it is unset. The setting may also be the text of a
/// JSON object. None if it is something else.
pub fn map_setting(project: &ProjectManifest, key: &str) -> Option<Map<String, Value>> {
    project.config.get(key).map_or(Some(Map::new()), parse_map)
}

/// Like [`map_setting`], for a value.
pub fn parse_map(value: &Value) -> Option<Map<String, Value>> {
    match value {
        Value::Null => Some(Map::new()),
        Value::String(text) if text.trim().is_empty() => Some(Map::new()),
        Value::String(text) => serde_json::from_str(text).ok(),
        Value::Object(map) => Some(map.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_may_be_text() {
        for value in [json!(null), json!(""), json!(" \n"), json!({}), json!("{}")] {
            assert_eq!(parse_map(&value), Some(Map::new()), "{value}");
        }
        let map = json!({"A": 1, "B": {"C": "x"}});
        assert_eq!(parse_map(&map).as_ref(), map.as_object());
        assert_eq!(parse_map(&json!(map.to_string())).as_ref(), map.as_object());
        for value in [json!("{A"), json!("[1]"), json!(["A"]), json!(5)] {
            assert_eq!(parse_map(&value), None, "{value}");
        }
    }
}
