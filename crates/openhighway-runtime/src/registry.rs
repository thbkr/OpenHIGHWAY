//! The search paths that Windows keeps for new processes.

use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    RegGetValueW,
};

/// The longest value that the registry should have, in UTF-16 units.
const MAX_LENGTH: usize = 1 << 20;

/// `Path` of the system and then that of the user, with variables such as `%SystemRoot%` in them.
/// Asking the system directly takes microseconds, starts no process, and keeps every character.
pub(crate) fn path_values() -> Vec<String> {
    let values = [
        text(
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            "Path",
        ),
        text(HKEY_CURRENT_USER, "Environment", "Path"),
    ];
    let values = values.into_iter().flatten();
    values.filter(|value| !value.is_empty()).collect()
}

fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (key, name) = (wide(key), wide(name));
    // With `RRF_NOEXPAND`, because the caller expands them.
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let mut buffer = vec![0u16; 4096];
    loop {
        let mut size = u32::try_from(buffer.len() * 2).ok()?;
        // SAFETY: the strings end with a zero, and `size` is the size of the buffer in bytes.
        let status = unsafe {
            RegGetValueW(
                root,
                key.as_ptr(),
                name.as_ptr(),
                flags,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS => {
                let length = buffer.iter().position(|unit| *unit == 0);
                return Some(String::from_utf16_lossy(&buffer[..length?]));
            }
            // Another program may have changed it in the meantime.
            ERROR_MORE_DATA if buffer.len() < MAX_LENGTH => buffer.resize(buffer.len() * 4, 0),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    /// Every Windows has one for the system.
    #[test]
    fn the_system_has_a_path() {
        let values = super::path_values();
        assert!(values[0].to_lowercase().contains("system32"), "{values:?}");
    }
}
