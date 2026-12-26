//! Turns the paths that people write into those that the kernel takes.

use alloc::string::String;

/// Puts a relative path behind `directory`, which is absolute, and takes out `.`, `..` and slashes
/// that mean nothing. `None` for an empty path.
pub fn resolve(directory: &str, path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let base = if path.starts_with('/') { "" } else { directory };
    let mut resolved = String::with_capacity(base.len() + path.len() + 1);
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => resolved.truncate(resolved.rfind('/').unwrap_or(0)),
            name => {
                resolved.push('/');
                resolved.push_str(name);
            }
        }
    }
    if resolved.is_empty() {
        resolved.push('/');
    }
    Some(resolved)
}

/// The path of something in a directory.
pub fn join(directory: &str, name: &str) -> String {
    let mut path = String::with_capacity(directory.len() + name.len() + 1);
    path.push_str(directory);
    if !directory.ends_with('/') {
        path.push('/');
    }
    path.push_str(name);
    path
}

/// The last part of a resolved path. `None` for the root.
pub fn last_name(resolved: &str) -> Option<&str> {
    resolved.rsplit('/').next().filter(|name| !name.is_empty())
}

/// Whether a resolved path leads to `directory` or something below it.
pub fn is_within(resolved: &str, directory: &str) -> bool {
    let rest = resolved.strip_prefix(directory.trim_end_matches('/'));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_become_absolute_and_plain() {
        for (directory, path, expected) in [
            ("/", "a", "/a"),
            ("/a/b", "c", "/a/b/c"),
            ("/a/b", "/c", "/c"),
            ("/a/b", "..", "/a"),
            ("/a/b", "../../..", "/"),
            ("/a/b", "../../../c/./d//", "/c/d"),
            ("/a", ".", "/a"),
            ("/a", "/", "/"),
            ("/a", "...", "/a/..."),
            ("/a", " ", "/a/ "),
        ] {
            assert_eq!(resolve(directory, path).as_deref(), Some(expected), "{directory} {path}");
        }
        assert_eq!(resolve("/a", ""), None);
    }

    #[test]
    fn parts_of_paths_are_found() {
        assert_eq!((join("/", "a"), join("/a", "b")), ("/a".to_owned(), "/a/b".to_owned()));
        assert_eq!((last_name("/a/b"), last_name("/")), (Some("b"), None));
        assert!(is_within("/a/b", "/a") && is_within("/a", "/a") && is_within("/a", "/"));
        assert!(!is_within("/ab", "/a") && !is_within("/", "/a"));
    }
}
