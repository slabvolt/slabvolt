//! Environment settings under the SLABVOLT_ prefix, with the pre-rename
//! OF_ prefix still honoured.

use std::ffi::OsString;

/// Value of `SLABVOLT_<name>` when it is set, otherwise of the legacy
/// `OF_<name>`, otherwise `None`.
///
/// An empty `SLABVOLT_<name>` still counts as set and wins over `OF_<name>`.
#[must_use]
pub fn env_var(name: &str) -> Option<OsString> {
    pick(
        std::env::var_os(format!("SLABVOLT_{name}")),
        std::env::var_os(format!("OF_{name}")),
    )
}

fn pick(slabvolt: Option<OsString>, legacy: Option<OsString>) -> Option<OsString> {
    slabvolt.or(legacy)
}

#[cfg(test)]
mod tests {
    use super::pick;
    use std::ffi::OsString;

    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    #[test]
    fn slabvolt_prefix_wins_over_legacy_of_prefix() {
        assert_eq!(pick(os("new"), os("old")), os("new"));
        assert_eq!(pick(os(""), os("old")), os(""));
    }

    #[test]
    fn legacy_of_prefix_is_the_fallback() {
        assert_eq!(pick(None, os("old")), os("old"));
    }

    #[test]
    fn unset_under_both_prefixes_is_none() {
        assert_eq!(pick(None, None), None);
    }
}
