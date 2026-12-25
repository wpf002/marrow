//! Absolute paths.

use abi::Error;
use abi::limits::PATH_BYTES;
use marrowfs::{Name, NameError};

const SEPARATOR: char = '/';

/// Every name in it has been checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Path<'a>(&'a str);

impl<'a> Path<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() > PATH_BYTES {
            return Err(Error::TooLong);
        }
        let text = str::from_utf8(bytes).map_err(|_| Error::BadPath)?;
        if !text.starts_with(SEPARATOR) {
            return Err(Error::BadPath);
        }
        for component in components(text) {
            Name::new(component).map_err(|error| match error {
                NameError::Invalid => Error::BadPath,
                NameError::TooLong => Error::TooLong,
            })?;
        }
        Ok(Self(text))
    }

    /// From the root down. The root itself has none.
    pub fn names(self) -> impl Iterator<Item = Name<'a>> {
        components(self.0).map(checked_name)
    }

    /// The directory that holds what the path names, and its name there. `None` for the root.
    pub fn split_last(self) -> Option<(Self, Name<'a>)> {
        let (directory, name) = self.0.trim_end_matches(SEPARATOR).rsplit_once(SEPARATOR)?;
        Some((Self(directory), checked_name(name)))
    }
}

fn components(text: &str) -> impl Iterator<Item = &str> {
    text.split(SEPARATOR).filter(|component| !component.is_empty())
}

fn checked_name(name: &str) -> Name<'_> {
    Name::new(name).expect("`parse` has checked every name")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(path: &str) -> Vec<&str> {
        Path::parse(path.as_bytes()).unwrap().names().map(|name| name.as_str()).collect()
    }

    #[test]
    fn slashes_only_separate() {
        assert_eq!(names("/"), [""; 0]);
        assert_eq!(names("///"), [""; 0]);
        assert_eq!(names("/a"), ["a"]);
        assert_eq!(names("//a///b c/"), ["a", "b c"]);
        assert_eq!(names("/...//.a/a."), ["...", ".a", "a."]);
        assert_eq!(names("/\u{e9}\u{1f600}"), ["\u{e9}\u{1f600}"]);
    }

    #[test]
    fn the_last_name_is_split_off() {
        let split = |path: &'static str| {
            let (directory, name) = Path::parse(path.as_bytes()).unwrap().split_last()?;
            let directory: Vec<_> = directory.names().map(|name| name.as_str()).collect();
            Some((directory, name.as_str()))
        };
        assert_eq!(split("/"), None);
        assert_eq!(split("////"), None);
        assert_eq!(split("/a"), Some((vec![], "a")));
        assert_eq!(split("//a//"), Some((vec![], "a")));
        assert_eq!(split("/a/b//c/"), Some((vec!["a", "b"], "c")));
    }

    #[test]
    fn everything_else_is_refused() {
        let refused: [&[u8]; 13] = [
            b"", b"a", b"a/b", b"./a", b"/.", b"/..", b"/a/../b", b"/a/./b", b"/a/..", b"/a\0",
            b"/a\nb", b"/\x7f", b"/\xff",
        ];
        for path in refused {
            assert_eq!(Path::parse(path), Err(Error::BadPath), "{path:?}");
        }
        assert_eq!(Path::parse(b"/a\xc3"), Err(Error::BadPath), "half a character");
    }

    #[test]
    fn lengths_have_limits() {
        let name = "n".repeat(abi::limits::FILE_NAME_BYTES);
        assert_eq!(names(&format!("/{name}")), [name.as_str()]);
        assert_eq!(Path::parse(format!("/{name}n").as_bytes()), Err(Error::TooLong));
        let longest = "/a".repeat(PATH_BYTES / 2);
        assert_eq!(names(&longest).len(), PATH_BYTES / 2);
        assert_eq!(Path::parse(format!("{longest}/").as_bytes()), Err(Error::TooLong));
    }
}
