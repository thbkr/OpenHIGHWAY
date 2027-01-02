//! Empty modules for the hard macros of a project, made from their LEF files. Linters and synthesis need
//! them where the sources do not have any.

use openhighway_core::{CoreError, MacroLefInfo, MacroReference, ProjectManifest, Result};
use openhighway_rtl::defines_module;
use openhighway_rtl::macro_pins::macro_stub;
use openhighway_runtime::ExecutionRuntime;
use openhighway_workspace::{Workspace, find_macro, inspect_macro_lef};
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::script::Script;

/// What a macro is to the sources of a project.
#[derive(Debug, Clone, PartialEq)]
pub enum MacroModule {
    /// They have a module with its name.
    Defined,
    /// An empty module with its ports.
    Stub(String),
    /// Its LEF cannot be read, with the reason.
    Unknown(String),
}

/// Prints LEF files without shapes, which make up most of them. Arguments: files.
const READ_PINS: &str = r#"
for file in "$@"; do
  echo "openhighway-lef:$file"
  if [ -r "$file" ]; then
    awk '$1 == "PORT" || $1 == "OBS" { shapes = 1; next }
      shapes { if ($1 == "END") shapes = 0; next }
      $1 != "FOREIGN" && $1 !~ /^ANTENNA/ { print }' "$file"
  fi
done
"#;
const TIMEOUT: Duration = Duration::from_secs(120);

/// The modules for all macros of a project, by name. `sources` are its files by path and text. Files that
/// are not in the workspace, such as those of a PDK in a container, are read with `runtime`.
pub async fn macro_modules(
    project: &ProjectManifest,
    sources: &[(String, String)],
    workspace_root: &Path,
    runtime: &dyn ExecutionRuntime,
    tool_root: &str,
    cancel: &CancellationToken,
) -> Result<Vec<(String, MacroModule)>> {
    let is_defined = |name: &str| sources.iter().any(|(_, text)| defines_module(text, name));
    let workspace = Workspace::open(workspace_root)?;
    let is_away = |reference: &&MacroReference| {
        let path = reference.lef_path.as_str();
        !path.is_empty() && !is_defined(&reference.name) && workspace.relative_path(path).is_err()
    };
    let away = project.macros.iter().filter(is_away);
    let away: Vec<String> = away.map(|reference| reference.lef_path.clone()).collect();
    let mut texts = String::new();
    if !away.is_empty() {
        let script = Script {
            code: READ_PINS,
            args: away.clone(),
            env: [].into(),
            timeout: TIMEOUT,
        };
        match script.run(runtime, tool_root, cancel).await {
            Ok(finished) => texts = finished.output,
            Err(e @ CoreError::Cancelled) => return Err(e),
            Err(e) => texts = format!("openhighway-problem:{e}"),
        }
    }
    let read_away = |reference: &MacroReference| -> Result<MacroLefInfo> {
        let path = reference.lef_path.as_str();
        let mut files = texts.split("openhighway-lef:");
        let text = files.find_map(|text| {
            let (name, text) = text.split_once('\n')?;
            (name == path).then_some(text)
        });
        let text = text.filter(|text| !text.trim().is_empty());
        let text = text.ok_or_else(|| CoreError::NotFound(format!("LEF file '{path}'")))?;
        find_macro(text, path, &reference.name)
    };
    let modules = project.macros.iter().map(|reference| {
        let name = &reference.name;
        let path = reference.lef_path.as_str();
        let module = if is_defined(name) {
            MacroModule::Defined
        } else {
            let info = if path.is_empty() {
                Err(CoreError::Config("it has no LEF file".into()))
            } else if away.iter().any(|away| away == path) {
                read_away(reference)
            } else {
                inspect_macro_lef(&workspace, path)
            };
            match info {
                Ok(info) => {
                    macro_stub(&info, name, sources).map_or(MacroModule::Defined, MacroModule::Stub)
                }
                Err(e) => MacroModule::Unknown(e.to_string()),
            }
        };
        (name.clone(), module)
    });
    Ok(modules.collect())
}
