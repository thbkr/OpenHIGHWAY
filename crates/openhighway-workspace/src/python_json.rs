//! Reads JSON as Python writes it.

use serde_json::Value;

/// What `json.dump` writes for numbers that JSON does not have.
const SPECIAL: [&str; 3] = ["-Infinity", "Infinity", "NaN"];

/// Reads a file such as `state_out.json` or `metrics.json` of LibreLane. Python writes `Infinity`, `-Infinity`
/// and `NaN`, e.g. for the slack of a design without a clock. These are not valid JSON and become `null` here,
/// except in strings.
pub fn parse_python_json(text: &str) -> serde_json::Result<Value> {
    // Most files have none of them, and some are large.
    serde_json::from_str(text).or_else(|_| serde_json::from_str(&without_special_numbers(text)))
}

fn without_special_numbers(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut rest = text;
    let mut in_string = false;
    while let Some(c) = rest.chars().next() {
        let mut special = SPECIAL.iter().filter(|_| !in_string);
        let len = match special.find(|word| rest.starts_with(**word)) {
            Some(word) => {
                cleaned.push_str("null");
                word.len()
            }
            None => {
                // An escaped character cannot end the string.
                let escaped = match in_string && c == '\\' {
                    true => rest[1..].chars().next().map_or(0, char::len_utf8),
                    false => 0,
                };
                in_string ^= c == '"';
                let len = c.len_utf8() + escaped;
                cleaned.push_str(&rest[..len]);
                len
            }
        };
        rest = &rest[len..];
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_that_json_does_not_have_become_null() {
        // As in the `state_out.json` of a step of LibreLane 3.
        let state = r#"{
    "nl": "/workspace/.openhighway-work/blk/runs/openhighway/52-fill/blk.nl.v",
    "spef": {"nom_*": "/workspace/54-rcx/nom/blk.nom.spef"},
    "metrics": {
        "timing__setup__ws__corner:nom_tt_025C_1v80": Infinity,
        "timing__hold__ws__corner:nom_tt_025C_1v80": -Infinity,
        "timing__setup__tns": NaN,
        "power__total": 0.00123,
        "all": [Infinity,-Infinity,NaN,-1.5e-3],
        "design__instance__count": 38
    }
}"#;
        assert!(serde_json::from_str::<Value>(state).is_err());
        let expected = json!({
            "nl": "/workspace/.openhighway-work/blk/runs/openhighway/52-fill/blk.nl.v",
            "spef": {"nom_*": "/workspace/54-rcx/nom/blk.nom.spef"},
            "metrics": {
                "timing__setup__ws__corner:nom_tt_025C_1v80": null,
                "timing__hold__ws__corner:nom_tt_025C_1v80": null,
                "timing__setup__tns": null,
                "power__total": 0.00123,
                "all": [null, null, null, -1.5e-3],
                "design__instance__count": 38,
            },
        });
        assert_eq!(parse_python_json(state).unwrap(), expected);
    }

    #[test]
    fn strings_stay_as_they_are() {
        // The numbers make sure that the text is not valid as it is.
        for (text, expected) in [
            (r#"["Infinity", Infinity]"#, json!(["Infinity", null])),
            (
                r#"["-Infinity NaN", -Infinity]"#,
                json!(["-Infinity NaN", null]),
            ),
            (
                r#"{"NaN": NaN, "a \" Infinity": "\\"}"#,
                json!({"NaN": null, "a \" Infinity": "\\"}),
            ),
            (
                r#"["\\", Infinity, "é\é NaN"]"#,
                Value::Null, // `\é` is no escape sequence.
            ),
            (r#"["한 Infinity", NaN]"#, json!(["한 Infinity", null])),
        ] {
            let found = parse_python_json(text).unwrap_or_default();
            assert_eq!(found, expected, "{text}");
        }
        let plain = r#"{"note": "Infinity", "count": 3}"#;
        let expected = json!({"note": "Infinity", "count": 3});
        assert_eq!(parse_python_json(plain).unwrap(), expected);
    }

    #[test]
    fn broken_files_are_still_errors() {
        for text in ["", "{\"a\": ", "{\"a\": Infinit}", "[+Infinity]", "[\"\\"] {
            assert!(parse_python_json(text).is_err(), "{text}");
        }
    }
}
