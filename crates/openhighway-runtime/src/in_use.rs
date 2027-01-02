//! Files that another program has open. Windows does not let anybody else have them then, and its messages neither
//! name the file nor tell what to do.

use std::io::{Error, ErrorKind};
use std::path::Path;

/// What somebody wants to do with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    /// Also moves and deletes it.
    Write,
}

/// `ERROR_ACCESS_DENIED`. Also for files that are write-protected.
const DENIED: i32 = 5;
/// `ERROR_SHARING_VIOLATION` and `ERROR_LOCK_VIOLATION`.
const IN_USE: [i32; 2] = [32, 33];

/// What to tell instead of an error if the reason is that another program has the file open. `None` for all others.
pub fn in_use(path: &str, access: Access, error: &Error) -> Option<Error> {
    let text = explanation(path, access, error, cfg!(windows))?;
    Some(Error::new(ErrorKind::PermissionDenied, text))
}

/// Like [`in_use`]. All other errors stay as they are.
pub fn explain_in_use(path: &str, access: Access, error: Error) -> Error {
    in_use(path, access, &error).unwrap_or(error)
}

/// Like [`explain_in_use`], for the result of an operation with a file.
pub(crate) fn explained<T>(
    path: &Path,
    access: Access,
    result: std::io::Result<T>,
) -> std::io::Result<T> {
    result.map_err(|e| explain_in_use(&path.display().to_string(), access, e))
}

fn explanation(path: &str, access: Access, error: &Error, is_windows: bool) -> Option<String> {
    // Other systems have other numbers. Paths that lead outside of the workspace through links have none, and neither
    // have errors that were explained already.
    let code = error.raw_os_error().filter(|_| is_windows)?;
    if IN_USE.contains(&code) {
        let what = match access {
            Access::Read => "read",
            Access::Write => "changed",
        };
        return Some(format!(
            "'{path}' cannot be {what}, because the file is in use by another program. Close it there and try again ({error})"
        ));
    }
    (code == DENIED && access == Access::Write).then(|| {
        format!(
            "'{path}' cannot be changed. Maybe the file is in use by another program: close it there and try again. If that does not help, it may be write-protected ({error})"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_other_programs_have_open_are_explained() {
        let explain = |code: i32, access, is_windows| {
            let error = Error::from_raw_os_error(code);
            explanation("rtl/top.v", access, &error, is_windows)
        };
        for code in [5, 32, 33] {
            let text = explain(code, Access::Write, true).unwrap();
            for part in [
                "'rtl/top.v' cannot be changed",
                "file is in use by another program",
                "lose it there and try again",
                &format!("os error {code}"),
            ] {
                assert!(text.contains(part), "{text}");
            }
            assert_eq!(explain(code, Access::Write, false), None);
        }
        // Not even reading is possible if the other program does not allow it. Without the permission to read, nobody
        // has to have it open.
        let text = explain(32, Access::Read, true).unwrap();
        assert!(text.starts_with("'rtl/top.v' cannot be read"), "{text}");
        assert_eq!(explain(5, Access::Read, true), None);
        // No space, and a link that leads outside.
        assert_eq!(explain(112, Access::Write, true), None);
        let outside = ErrorKind::PermissionDenied.into();
        assert_eq!(explanation("a", Access::Write, &outside, true), None);
    }
}
