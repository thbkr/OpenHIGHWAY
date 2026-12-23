//! Project settings as sent by the generated forms, and checks for values that end up in scripts.

use openhighway_core::{ConfigFieldType, ConfigSchema, CoreError, ProjectManifest, Result};
use serde_json::Value;

/// Run directory of a project, relative to the workspace root.
pub fn work_dir(project: &ProjectManifest) -> String {
    let id = &project.id;
    let mut slug: String = id
        .chars()
        .map(|c| if is_name_char(c) { c } else { '_' })
        .collect();
    if slug.is_empty() || slug != *id {
        // Keep ids apart that only differ in replaced characters (FNV-1a, stable across builds).
        let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        slug = format!("{slug}-{hash:016x}");
    }
    format!(".openhighway-work/{slug}")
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
        let text = value
            .as_str()
            .map(|s| s.trim().to_string())
            .ok_or_else(|| CoreError::Config(format!("'{key}' must be text, got {value}")))?;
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

/// Rejects characters that are special to make, Tcl, the shell, or file name patterns. Make
/// cannot quote spaces in lists.
pub fn is_plain_path(s: &str) -> bool {
    !s.starts_with('-')
        && !s
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "$#%:;\\'\"`*?[](){}|&<>!=".contains(c))
}
