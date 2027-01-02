//! Shows files in the file manager of the operating system.

use openhighway_core::{Result, RevealPathResponse};
#[cfg(not(windows))]
use std::path::Path;

use crate::files::Workspace;

/// How the file manager is started. Never with something that it would run or open in another
/// application.
#[cfg(not(windows))]
pub(crate) fn launch(path: &Path, is_dir: bool, is_macos: bool) -> crate::viewer::ViewerLaunch {
    let (program, args) = if !is_macos {
        // There is no common way to select a file.
        let parent = path.parent().filter(|_| !is_dir);
        ("xdg-open", vec![parent.unwrap_or(path).into()])
    } else if is_dir && path.extension().is_none() {
        ("open", vec![path.into()])
    } else {
        // Applications are directories.
        ("open", vec!["-R".into(), path.into()])
    };
    crate::viewer::ViewerLaunch {
        programs: vec![program.into()],
        args,
        ..Default::default()
    }
}

/// The usual form of an absolute path from `canonicalize`, which Explorer and others do not understand.
#[cfg(any(windows, test))]
pub(crate) fn explorer_path(path: &str) -> String {
    if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    path.strip_prefix(r"\\?\").unwrap_or(path).into()
}

/// Opens a directory of the workspace in the file manager, or the one that has the file. The
/// workspace itself is `""`.
pub fn reveal(workspace: &Workspace, path: &str) -> Result<RevealPathResponse> {
    let relative = workspace.relative_path(path)?;
    let real = if relative.is_empty() {
        workspace.real_root.clone()
    } else {
        workspace.locate(&relative)?
    };
    #[cfg(not(windows))]
    launch(&real, real.is_dir(), cfg!(target_os = "macos"))
        .start("the file manager", "xdg-utils on Linux")?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let shown = explorer_path(&real.to_string_lossy());
        // Names cannot contain quotes. Explorer needs them after the comma, not around it all.
        let argument = if real.is_dir() {
            format!("\"{shown}\"")
        } else {
            format!("/select,\"{shown}\"")
        };
        // Its exit code says nothing.
        let explorer = std::process::Command::new("explorer.exe")
            .raw_arg(argument)
            .spawn();
        explorer.map_err(|e| {
            openhighway_core::CoreError::Runtime(format!("Explorer could not start: {e}"))
        })?;
    }
    Ok(RevealPathResponse {
        revealed: true,
        path: relative,
    })
}
