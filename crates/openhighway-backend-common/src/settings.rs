//! Project settings as sent by the generated forms, and checks for values that end up in scripts.

use openhighway_core::{ConfigFieldType, ConfigSchema, CoreError, ProjectManifest, Result};
use openhighway_workspace::is_plain_path;
use serde_json::{Map, Value};

/// Run directory of a project, relative to the workspace root.
pub fn work_dir(project: &ProjectManifest) -> String {
    openhighway_workspace::work_dir(&project.id)
}

/// A rectangle in µm: left, bottom, right, top.
pub type Area = [f64; 4];

/// An explicitly given size of the chip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Floorplan {
    pub die: Area,
    /// Inside of the die.
    pub core: Option<Area>,
}

/// Reads configured values, falling back to the defaults of the schema.
pub struct Settings<'a> {
    project: &'a ProjectManifest,
    schema: &'a ConfigSchema,
}

impl<'a> Settings<'a> {
    pub fn new(project: &'a ProjectManifest, schema: &'a ConfigSchema) -> Self {
        Self { project, schema }
    }

    /// The configured value, or the schema default if it is unset, together with the field type.
    fn value(&self, key: &str) -> (Value, &ConfigFieldType) {
        let field = self
            .schema
            .sections
            .iter()
            .flat_map(|s| &s.fields)
            .find(|f| f.key == key)
            .expect("setting is declared in the schema");
        let configured = self.project.config.get(key).filter(|v| match v {
            Value::Null => false,
            Value::String(s) => !s.trim().is_empty(),
            _ => true,
        });
        let value = configured.or(field.default_value.as_ref());
        (value.cloned().unwrap_or(Value::Null), &field.field_type)
    }

    pub fn text(&self, key: &str) -> Result<String> {
        let (value, field_type) = self.value(key);
        let text = match (&value, field_type) {
            (Value::String(s), _) => s.trim().to_string(),
            // Choices between `true`, `false` and more were plain booleans before.
            (Value::Bool(flag), ConfigFieldType::Enum { .. }) => flag.to_string(),
            _ => {
                return Err(CoreError::Config(format!(
                    "'{key}' must be text, got {value}"
                )));
            }
        };
        if let ConfigFieldType::Enum { options } = field_type
            && !options.iter().any(|o| o.value == text)
        {
            return Err(CoreError::Config(format!(
                "'{text}' is not a valid '{key}'"
            )));
        }
        Ok(text)
    }

    /// Like [`Self::text`], for settings that may be left blank.
    pub fn optional_text(&self, key: &str) -> Result<Option<String>> {
        match self.value(key).0 {
            Value::Null => Ok(None),
            _ => self.text(key).map(Some),
        }
    }

    /// Accepts JSON numbers and numeric strings, as sent by HTML form fields.
    pub fn number(&self, key: &str) -> Result<f64> {
        let (value, field_type) = self.value(key);
        let number = match &value {
            Value::String(s) => s.trim().parse().ok(),
            other => other.as_f64(),
        }
        .filter(|n: &f64| n.is_finite())
        .ok_or_else(|| CoreError::Config(format!("'{key}' must be a number, got {value}")))?;

        let (min, max) = match field_type {
            ConfigFieldType::Integer { min, max } => (min.map(|m| m as f64), max.map(|m| m as f64)),
            ConfigFieldType::Float { min, max, .. } => (*min, *max),
            _ => (None, None),
        };
        if min.is_some_and(|m| number < m) || max.is_some_and(|m| number > m) {
            return Err(CoreError::Config(format!(
                "'{key}' = {number} is outside the allowed range {}..{}",
                min.unwrap_or(f64::NEG_INFINITY),
                max.unwrap_or(f64::INFINITY)
            )));
        }
        Ok(number)
    }

    /// Like [`Self::number`], for settings that may be left blank.
    pub fn optional_number(&self, key: &str) -> Result<Option<f64>> {
        match self.value(key).0 {
            Value::Null => Ok(None),
            _ => self.number(key).map(Some),
        }
    }

    /// Die and core area, for settings that may be left blank.
    pub fn floorplan(&self, die_key: &str, core_key: &str) -> Result<Option<Floorplan>> {
        let area = |key| {
            let text = self.optional_text(key)?;
            text.map(|text| parse_area(key, &text)).transpose()
        };
        match (area(die_key)?, area(core_key)?) {
            (None, None) => Ok(None),
            (None, Some(_)) => Err(CoreError::Config(format!(
                "'{core_key}' needs '{die_key}' to be set as well"
            ))),
            (Some(die), Some(core))
                if core[0] < die[0] || core[1] < die[1] || core[2] > die[2] || core[3] > die[3] =>
            {
                Err(CoreError::Config(format!(
                    "'{core_key}' must be inside of '{die_key}'"
                )))
            }
            (Some(die), core) => Ok(Some(Floorplan { die, core })),
        }
    }

    /// Like [`Self::optional_number`], for settings that count something.
    pub fn optional_integer(&self, key: &str) -> Result<Option<i64>> {
        match self.optional_number(key)? {
            Some(number) if number.fract() != 0.0 => Err(CoreError::Config(format!(
                "'{key}' must be a whole number, got {number}"
            ))),
            number => Ok(number.map(|n| n as i64)),
        }
    }

    /// Like [`Self::optional_text`], for values that must have a certain form.
    pub fn optional_checked(
        &self,
        key: &str,
        what: &str,
        valid: impl Fn(&str) -> bool,
    ) -> Result<Option<String>> {
        let text = self.optional_text(key)?.filter(|text| !text.is_empty());
        if let Some(text) = &text {
            check(text, what, valid)?;
        }
        Ok(text)
    }

    /// Path of a constraint file in the workspace.
    pub fn optional_sdc_file(&self, key: &str) -> Result<Option<String>> {
        self.optional_checked(
            key,
            &format!("'{key}' (a path of an .sdc file inside the workspace)"),
            is_sdc_file,
        )
    }

    /// Choice between `true`, `false` and the default of the tool.
    pub fn choice(&self, key: &str) -> Result<Option<bool>> {
        Ok(match self.text(key)?.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        })
    }

    /// Verilog macros separated by spaces: `NAME` or `NAME=VALUE`, optionally as `-DNAME`.
    pub fn defines(&self, key: &str) -> Result<Vec<String>> {
        let text = self.optional_text(key)?.unwrap_or_default();
        let define = |word: &str| {
            let define = word.strip_prefix("-D").unwrap_or(word);
            let (name, value) = define.split_once('=').unwrap_or((define, "1"));
            if is_identifier(name) && is_verilog_value(value) {
                Ok(define.to_string())
            } else {
                Err(CoreError::Config(format!(
                    "'{key}' must be NAME or NAME=VALUE separated by spaces, got '{word}'"
                )))
            }
        };
        text.split_whitespace().map(define).collect()
    }

    /// Parameters separated by spaces: `NAME=VALUE`.
    pub fn parameters(&self, key: &str) -> Result<Vec<(String, String)>> {
        let text = self.optional_text(key)?.unwrap_or_default();
        let parameter = |word: &str| match word.split_once('=') {
            Some((name, value)) if is_identifier(name) && is_verilog_value(value) => {
                Ok((name.to_string(), value.to_string()))
            }
            _ => Err(CoreError::Config(format!(
                "'{key}' must be NAME=VALUE separated by spaces, got '{word}'"
            ))),
        };
        text.split_whitespace().map(parameter).collect()
    }

    /// A map of further settings. Empty if it is unset.
    pub fn key_values(&self, key: &str) -> Result<Map<String, Value>> {
        match self.value(key).0 {
            Value::Null => Ok(Map::new()),
            Value::Object(map) => Ok(map),
            other => Err(CoreError::Config(format!(
                "'{key}' must be an object with names and values, got {other}"
            ))),
        }
    }

    /// Accepts JSON booleans and their text form.
    pub fn flag(&self, key: &str) -> Result<bool> {
        match self.value(key).0 {
            Value::Bool(flag) => Ok(flag),
            Value::String(s) if s.trim() == "true" => Ok(true),
            Value::String(s) if s.trim() == "false" => Ok(false),
            other => Err(CoreError::Config(format!(
                "'{key}' must be true or false, got {other}"
            ))),
        }
    }
}

/// Reads `x0 y0 x1 y1`.
fn parse_area(key: &str, text: &str) -> Result<Area> {
    let numbers = text.split_whitespace().map(|n| n.parse().ok());
    let numbers: Option<Vec<f64>> = numbers.collect();
    match numbers.as_deref() {
        Some(&[x0, y0, x1, y1])
            if x0 >= 0.0 && y0 >= 0.0 && x0 < x1 && y0 < y1 && x1.is_finite() && y1.is_finite() =>
        {
            // Turns -0 into 0.
            Ok([x0 + 0.0, y0 + 0.0, x1, y1])
        }
        _ => Err(CoreError::Config(format!(
            "'{key}' must be 'x0 y0 x1 y1' in um with 0 <= x0 < x1 and 0 <= y0 < y1, got '{text}'"
        ))),
    }
}

/// Fails with a configuration error naming the setting, unless the value is valid.
pub fn check(value: &str, what: &str, valid: impl Fn(&str) -> bool) -> Result<()> {
    if !value.is_empty() && valid(value) {
        Ok(())
    } else {
        Err(CoreError::Config(format!("invalid {what} '{value}'")))
    }
}

/// Letters, digits, `_` and `-`.
pub fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// A plain Verilog or SPICE identifier.
pub fn is_identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A number such as `8`, `-1`, `1.5` or `8'hFF`, or a plain word.
fn is_verilog_value(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_'.+-".contains(c))
}

/// A `.sdc` file that cannot be outside of the workspace.
fn is_sdc_file(path: &str) -> bool {
    let is_sdc = path.rsplit_once('.');
    is_sdc.is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("sdc"))
        && is_plain_path(path)
        && !path.starts_with('/')
        && !path.split('/').any(|part| part == "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_are_four_ordered_numbers() {
        let area = |text| parse_area("die_area", text);
        assert_eq!(area("0 0 800 800").unwrap(), [0.0, 0.0, 800.0, 800.0]);
        assert_eq!(area("-0 .5\t1e2 7").unwrap(), [0.0, 0.5, 100.0, 7.0]);
        assert!(area("-0 0 1 1").unwrap()[0].is_sign_positive());
        for wrong in [
            "",
            "0 0 800",
            "0 0 800 800 800",
            "0,0,800,800",
            "0 0 800 x",
            "-1 0 800 800",
            "0 -1 800 800",
            "800 0 800 800",
            "0 9 800 8",
            "0 0 inf 800",
            "0 0 800 1e999",
            "nan 0 800 800",
            "0 0 800 nan",
        ] {
            let message = area(wrong).unwrap_err().to_string();
            assert!(message.contains("'die_area' must be"), "{wrong}: {message}");
        }
    }
}
