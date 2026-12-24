use crate::NameError;

const BASE_LENGTH: usize = 8;
const EXTENSION_LENGTH: usize = 3;
pub(crate) const NAME_LENGTH: usize = BASE_LENGTH + EXTENSION_LENGTH;
const PADDING: u8 = b' ';
const PUNCTUATION: &str = "!#$%&'()-@^_`{}~";

/// An 8.3 file name as stored on disk: upper case and padded with spaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortName([u8; NAME_LENGTH]);

impl ShortName {
    pub fn new(name: &str) -> Result<Self, NameError> {
        let (base, extension) = name.split_once('.').unwrap_or((name, ""));
        if base.is_empty() {
            return Err(NameError::Empty);
        }
        let mut bytes = [PADDING; NAME_LENGTH];
        let (base_field, extension_field) = bytes.split_at_mut(BASE_LENGTH);
        fill(base_field, base, is_name_character)?;
        fill(extension_field, extension, is_name_character)?;
        Ok(Self(bytes))
    }

    pub(crate) const fn bytes(&self) -> &[u8; NAME_LENGTH] {
        &self.0
    }
}

/// A volume label as stored on disk: upper case and padded with spaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeLabel([u8; NAME_LENGTH]);

impl VolumeLabel {
    pub fn new(label: &str) -> Result<Self, NameError> {
        if label.trim().is_empty() {
            return Err(NameError::Empty);
        }
        let mut bytes = [PADDING; NAME_LENGTH];
        fill(&mut bytes, label, |character| character == ' ' || is_name_character(character))?;
        Ok(Self(bytes))
    }

    pub(crate) const fn bytes(&self) -> &[u8; NAME_LENGTH] {
        &self.0
    }
}

fn is_name_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || PUNCTUATION.contains(character)
}

fn fill(field: &mut [u8], text: &str, is_allowed: fn(char) -> bool) -> Result<(), NameError> {
    if let Some(character) = text.chars().find(|&character| !is_allowed(character)) {
        return Err(NameError::InvalidCharacter(character));
    }
    if text.len() > field.len() {
        return Err(NameError::TooLong);
    }
    for (slot, byte) in field.iter_mut().zip(text.bytes()) {
        *slot = byte.to_ascii_uppercase();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names_are_upper_cased_and_padded() {
        assert_eq!(ShortName::new("kernel.elf").unwrap().bytes(), b"KERNEL  ELF");
        assert_eq!(ShortName::new("BOOTX64.EFI").unwrap().bytes(), b"BOOTX64 EFI");
        assert_eq!(ShortName::new("EFI").unwrap().bytes(), b"EFI        ");
    }

    #[test]
    fn names_that_do_not_fit_8_3_are_refused() {
        assert_eq!(ShortName::new(""), Err(NameError::Empty));
        assert_eq!(ShortName::new(".elf"), Err(NameError::Empty));
        assert_eq!(ShortName::new("ninechars"), Err(NameError::TooLong));
        assert_eq!(ShortName::new("a.html"), Err(NameError::TooLong));
        assert_eq!(ShortName::new("a.b.c"), Err(NameError::InvalidCharacter('.')));
        assert_eq!(ShortName::new("a b"), Err(NameError::InvalidCharacter(' ')));
        assert_eq!(ShortName::new("a/b"), Err(NameError::InvalidCharacter('/')));
        assert_eq!(ShortName::new("\u{e9}"), Err(NameError::InvalidCharacter('\u{e9}')));
    }

    #[test]
    fn labels_may_contain_spaces() {
        assert_eq!(VolumeLabel::new("Marrow OS").unwrap().bytes(), b"MARROW OS  ");
        assert_eq!(VolumeLabel::new("  "), Err(NameError::Empty));
        assert_eq!(VolumeLabel::new("twelve chars"), Err(NameError::TooLong));
    }
}
