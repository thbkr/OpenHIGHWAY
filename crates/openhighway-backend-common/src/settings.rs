//! Project settings as sent by the generated forms, and checks for values that end up in scripts.

use openhighway_core::{ConfigFieldType, ConfigSchema, CoreError, ProjectManifest, Result};
use openhighway_viz_core::{DieSize, die_size};
use openhighway_workspace::{is_plain_path, parse_map};
use serde_json::{Map, Value};

/// Run directory of a project, relative to the workspace root.
pub fn work_dir(project: &ProjectManifest) -> String {
    openhighway_workspace::work_dir(&project.id)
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

    /// Die and core area, for settings that may be left blank. The floorplan of the project fills in.
    pub fn die_size(&self, die_key: &str, core_key: &str) -> Result<Option<DieSize>> {
        let (die, core) = (self.optional_text(die_key)?, self.optional_text(core_key)?);
        die_size(
            (die_key, die.as_deref()),
            (core_key, core.as_deref()),
            self.project.floorplan.as_ref(),
        )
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

    /// Path of a file in the workspace, with one of the extensions of the field.
    pub fn optional_file(&self, key: &str) -> Result<Option<String>> {
        let extensions = match self.value(key).1 {
            ConfigFieldType::FilePath { extensions } => extensions.as_slice(),
            _ => &[],
        };
        let kinds: Vec<String> = extensions.iter().map(|e| format!(".{e}")).collect();
        self.optional_checked(
            key,
            &format!(
                "'{key}' (a path of a {} file inside the workspace)",
                kinds.join(" or ")
            ),
            |path| is_workspace_file(path, extensions),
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

    /// A map of further settings, or its JSON text. Empty if it is unset.
    pub fn key_values(&self, key: &str) -> Result<Map<String, Value>> {
        let value = self.value(key).0;
        parse_map(&value).ok_or_else(|| {
            CoreError::Config(format!(
                "'{key}' must be an object with names and values, got {value}"
            ))
        })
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

/// Whether a path has one of the extensions and cannot be outside of the workspace.
fn is_workspace_file(path: &str, extensions: &[String]) -> bool {
    let is_kind = path
        .rsplit_once('.')
        .is_some_and(|(_, e)| extensions.iter().any(|known| known.eq_ignore_ascii_case(e)));
    is_kind
        && is_plain_path(path)
        && !path.starts_with('/')
        && !path.split('/').any(|part| part == "..")
}
