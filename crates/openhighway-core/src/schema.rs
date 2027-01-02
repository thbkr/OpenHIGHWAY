use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Declarative configuration schema so the UI can render typed forms without hardcoding backend options.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSchema {
    pub backend_id: String,
    pub version: String,
    pub sections: Vec<ConfigSection>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSection {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub fields: Vec<ConfigField>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigField {
    pub key: String,
    pub label: String,
    pub description: String,
    pub field_type: ConfigFieldType,
    pub required: bool,
    pub default_value: Option<serde_json::Value>,
    pub unit: Option<String>,
    /// Marks advanced tuning knobs hidden behind an "Advanced" toggle in the UI.
    pub advanced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConfigFieldType {
    String,
    Integer { min: Option<i64>, max: Option<i64> },
    Float { min: Option<f64>, max: Option<f64>, step: Option<f64> },
    Boolean,
    Enum { options: Vec<EnumOption> },
    FilePath { extensions: Vec<String> },
    FileList { extensions: Vec<String> },
    KeyValueMap,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnumOption {
    pub value: String,
    pub label: String,
}

/// Concrete key-value config map edited by the GUI and consumed by a FlowBackend.
pub type ConfigValues = BTreeMap<String, serde_json::Value>;
