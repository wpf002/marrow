//! Reads the binary PPM files written by QEMU's `screendump`.

pub type Color = [u8; 3];

const MAGIC: &str = "P6";
/// One byte per channel. Deeper files use two.
const MAXIMUM_VALUE: &str = "255";

#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    /// Row by row from the top left. Always `width * height` long.
    pub pixels: Vec<Color>,
}

pub fn parse(bytes: &[u8]) -> Result<Image, String> {
    let mut rest = bytes;
    if next_token(&mut rest)? != MAGIC {
        return Err("not a binary PPM file".to_owned());
    }
    let width = dimension(&mut rest)?;
    let height = dimension(&mut rest)?;
    if next_token(&mut rest)? != MAXIMUM_VALUE {
        return Err("PPM channels are not 8 bits wide".to_owned());
    }
    let (pixels, partial_pixel) = rest.as_chunks::<3>();
    if width.checked_mul(height) != Some(pixels.len()) || !partial_pixel.is_empty() {
        return Err(format!("PPM of {width}x{height} has {} bytes of pixels", rest.len()));
    }
    Ok(Image { width, height, pixels: pixels.to_vec() })
}

fn dimension(rest: &mut &[u8]) -> Result<usize, String> {
    let token = next_token(rest)?;
    token.parse().map_err(|_| format!("PPM dimension {token:?} is not a number"))
}

/// Returns the next header field and consumes the single whitespace byte that ends it.
fn next_token<'a>(rest: &mut &'a [u8]) -> Result<&'a str, String> {
    *rest = rest.trim_ascii_start();
    while rest.starts_with(b"#") {
        let end = rest.iter().position(|&byte| byte == b'\n').unwrap_or(rest.len());
        *rest = rest[end..].trim_ascii_start();
    }
    let end = rest.iter().position(u8::is_ascii_whitespace).ok_or("PPM header is cut short")?;
    let token = str::from_utf8(&rest[..end]).map_err(|_| "PPM header is not text")?;
    *rest = &rest[end + 1..];
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_header_and_pixels() {
        // The first pixel starts with a byte that is also whitespace.
        let image = parse(b"P6\n# note\n2 1\n255\n\x0a\x01\x02\xff\xfe\xfd").unwrap();
        assert_eq!(image, Image { width: 2, height: 1, pixels: vec![[10, 1, 2], [255, 254, 253]] });
    }

    #[test]
    fn rejects_other_formats_and_wrong_lengths() {
        assert_eq!(parse(b"P3\n1 1\n255\n0 0 0"), Err("not a binary PPM file".to_owned()));
        assert!(parse(b"P6\n1 1\n65535\n\0\0\0\0\0\0").unwrap_err().contains("8 bits"));
        assert!(parse(b"P6\n1 x\n255\n").unwrap_err().contains("\"x\""));
        for truncated in [&b""[..], b"P6\n1 1", b"P6\n1 1\n255\n\0\0", b"P6\n1 1\n255\n\0\0\0\0"] {
            assert!(parse(truncated).is_err());
        }
    }
}
