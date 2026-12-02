//! Why a plug-in binary would not load, in words that tell a missing dependency from a wrong
//! architecture (Windows reports both as "LoadLibraryExW failed" without its error code).

/// What a Windows loader error code means for a plug-in binary, when it is a common one.
pub fn windows_load_hint(code: i32) -> Option<&'static str> {
    Some(match code {
        126 => "a DLL it depends on is missing (or not where it looks for it)",
        127 => "a DLL it depends on is the wrong version (a function it needs is not in it)",
        193 => "it is not a 64-bit Windows binary (a 32-bit or ARM plug-in, or a damaged file)",
        216 => "it is built for another processor",
        1114 => "its own start-up code failed",
        14001 => "a runtime it needs is not installed (often the Microsoft Visual C++ Redistributable)",
        5 => "Windows refused access to it (permissions or security software)",
        2 | 3 => "the file is not there",
        _ => return None,
    })
}

/// The text of a library load error: every cause in the chain (libloading's own message hides
/// the OS error), and on Windows the error code and what it usually means, e.g.
/// "LoadLibraryExW failed: The specified module could not be found. (os error 126): a DLL it
/// depends on is missing (or not where it looks for it)".
pub fn load_error_text(e: &(dyn std::error::Error + 'static)) -> String {
    let mut text = e.to_string();
    let mut code = None;
    let mut cause = e.source();
    while let Some(c) = cause {
        text.push_str(": ");
        text.push_str(&c.to_string());
        if let Some(io) = c.downcast_ref::<std::io::Error>() {
            code = code.or(io.raw_os_error());
        }
        cause = c.source();
    }
    if cfg!(windows)
        && let Some(hint) = code.and_then(windows_load_hint)
    {
        text.push_str(": ");
        text.push_str(hint);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Wrapped(std::io::Error);

    impl std::fmt::Display for Wrapped {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("LoadLibraryExW failed")
        }
    }

    impl std::error::Error for Wrapped {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn the_os_error_and_its_meaning_are_spelled_out() {
        let e = Wrapped(std::io::Error::from_raw_os_error(126));
        let t = load_error_text(&e);
        assert!(t.starts_with("LoadLibraryExW failed: ") && t.contains("126"), "the OS error is kept: {t}");
        if cfg!(windows) {
            assert!(t.ends_with("a DLL it depends on is missing (or not where it looks for it)"), "{t}");
        }
        assert!(windows_load_hint(193).is_some_and(|h| h.contains("64-bit")));
        assert_ne!(windows_load_hint(126), windows_load_hint(193), "a missing DLL reads differently from a wrong architecture");
        assert_eq!(windows_load_hint(4242), None);
        assert_eq!(load_error_text(&std::io::Error::other("plain")), "plain");
    }
}
