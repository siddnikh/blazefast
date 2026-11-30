//! Turns a downloaded attachment into what an agent receives: a small
//! picture, a document's bytes or text, or a voice note's audio, each under a
//! cap. Everything here runs on a blocking thread and decodes under limits,
//! since the files were made by other people.

use std::io::Cursor;

use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader};

/// The longest side of a picture handed to an agent, in pixels: what vision
/// models take without scaling it again.
pub const LONG_SIDE: u32 = 1568;
/// The largest encoded picture handed to an agent.
pub const PICTURE_BYTES: usize = 1024 * 1024;
/// The largest attachment an agent may have downloaded, as for an automatic
/// download.
pub const DOWNLOAD_BYTES: u64 = crate::model::ATTACHMENT_DOWNLOAD_LIMIT;
/// The largest document handed over whole.
pub const DOCUMENT_BYTES: u64 = 10 * 1024 * 1024;
/// The most characters of a plain text document handed over.
pub const TEXT_CHARS: usize = 100_000;
/// The largest audio file handed over whole.
pub const AUDIO_BYTES: u64 = 16 * 1024 * 1024;

/// A picture ready to hand over.
#[derive(Debug)]
pub struct Picture {
    pub data: Vec<u8>,
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
    /// The size it was decoded at.
    pub original: (u32, u32),
}

fn limits() -> image::Limits {
    let mut limits = image::Limits::no_limits();
    limits.max_image_width = Some(30_000);
    limits.max_image_height = Some(30_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    limits
}

/// Decodes a still image, or the first frame of an animated one, under the
/// same bounds the window's image loader uses.
pub fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "the picture could not be read".to_owned())?;
    if reader.format().is_none() {
        return Err("the picture is in a format BlazeFast does not read".into());
    }
    reader.limits(limits());
    reader
        .decode()
        .map_err(|_| "the picture could not be decoded".to_owned())
}

/// `image` scaled so its longest side is at most `side`.
fn fit(image: DynamicImage, side: u32) -> DynamicImage {
    let (width, height) = image.dimensions();
    if width.max(height) <= side {
        return image;
    }
    image.resize(side, side, image::imageops::FilterType::Triangle)
}

fn encode(image: &DynamicImage, format: ImageFormat, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match format {
        ImageFormat::Png => image
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .ok()?,
        _ => {
            let rgb = image.to_rgb8();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                .encode_image(&rgb)
                .ok()?
        }
    }
    Some(out)
}

/// A picture for an agent: at most [`LONG_SIDE`] on its longest side and
/// [`PICTURE_BYTES`] encoded. A sticker with transparency stays a PNG while
/// one fits; everything else becomes a JPEG.
pub fn picture(image: DynamicImage, keep_alpha: bool) -> Result<Picture, String> {
    let original = image.dimensions();
    let mut image = fit(image, LONG_SIDE);
    let alpha = keep_alpha && image.color().has_alpha();
    loop {
        let (width, height) = image.dimensions();
        if alpha
            && let Some(data) = encode(&image, ImageFormat::Png, 0)
            && data.len() <= PICTURE_BYTES
        {
            return Ok(Picture {
                data,
                mime: "image/png",
                width,
                height,
                original,
            });
        }
        for quality in [80, 65, 50] {
            if let Some(data) = encode(&image, ImageFormat::Jpeg, quality)
                && data.len() <= PICTURE_BYTES
            {
                return Ok(Picture {
                    data,
                    mime: "image/jpeg",
                    width,
                    height,
                    original,
                });
            }
        }
        if width.max(height) <= 64 {
            return Err("the picture could not be made small enough".into());
        }
        image = fit(image, width.max(height) * 3 / 4);
    }
}

/// Whether a document is plain text an agent can be given as words.
pub fn is_text(mime: &str, file_name: Option<&str>) -> bool {
    let mime = mime.split(';').next().unwrap_or_default().trim();
    if mime.starts_with("text/")
        || matches!(
            mime,
            "application/json" | "application/csv" | "application/x-ndjson"
        )
    {
        return true;
    }
    let extension = file_name
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, extension)| extension.to_ascii_lowercase());
    matches!(
        extension.as_deref(),
        Some("txt" | "csv" | "tsv" | "md" | "markdown" | "json" | "log")
    )
}

/// A text document's words, at most [`TEXT_CHARS`] of them, and whether it
/// was cut.
pub fn text(bytes: &[u8]) -> (String, bool) {
    let text = String::from_utf8_lossy(bytes);
    match text.char_indices().nth(TEXT_CHARS) {
        Some((end, _)) => (text[..end].to_owned(), true),
        None => (text.into_owned(), false),
    }
}

/// The type an agent is told a file has, without parameters such as
/// `codecs=opus`.
pub fn bare_mime(mime: &str) -> String {
    let bare = mime.split(';').next().unwrap_or_default().trim();
    if bare.is_empty() {
        "application/octet-stream".into()
    } else {
        bare.to_ascii_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let image = if alpha {
            DynamicImage::ImageRgba8(image::RgbaImage::from_fn(width, height, |x, y| {
                image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, (x % 200) as u8])
            }))
        } else {
            DynamicImage::ImageRgb8(image::RgbImage::from_fn(width, height, |x, y| {
                image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x * y) % 256) as u8])
            }))
        };
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn a_large_photo_is_scaled_to_the_long_side_and_kept_small() {
        let picture = picture(decode(&png(4000, 3000, false)).unwrap(), false).unwrap();
        assert_eq!(picture.mime, "image/jpeg");
        assert_eq!((picture.width, picture.height), (1568, 1176));
        assert_eq!(picture.original, (4000, 3000));
        assert!(picture.data.len() <= PICTURE_BYTES);
        let back = decode(&picture.data).unwrap();
        assert_eq!(back.dimensions(), (1568, 1176));
    }

    #[test]
    fn a_small_picture_keeps_its_size_and_a_sticker_its_transparency() {
        let photo = picture(decode(&png(300, 200, false)).unwrap(), false).unwrap();
        assert_eq!((photo.width, photo.height), (300, 200));
        let sticker = picture(decode(&png(512, 512, true)).unwrap(), true).unwrap();
        assert_eq!(sticker.mime, "image/png");
        let flat = picture(decode(&png(512, 512, true)).unwrap(), false).unwrap();
        assert_eq!(flat.mime, "image/jpeg");
    }

    #[test]
    fn noise_that_compresses_badly_still_fits_the_cap() {
        let mut seed = 1u32;
        let noise = DynamicImage::ImageRgb8(image::RgbImage::from_fn(1568, 1568, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = seed.to_le_bytes();
            image::Rgb([a, b, c])
        }));
        let picture = picture(noise, false).unwrap();
        assert!(
            picture.data.len() <= PICTURE_BYTES,
            "{}",
            picture.data.len()
        );
    }

    #[test]
    fn a_picture_bomb_is_refused_before_it_is_allocated() {
        // A PNG header declaring 40000 x 40000 pixels.
        let mut bomb = png(1, 1, false);
        bomb[16..20].copy_from_slice(&40_000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&40_000u32.to_be_bytes());
        assert!(decode(&bomb).is_err());
        assert!(decode(b"not a picture").is_err());
    }

    #[test]
    fn text_documents_are_known_by_type_or_name_and_cut_at_the_cap() {
        assert!(is_text("text/plain; charset=utf-8", None));
        assert!(is_text("application/octet-stream", Some("data.CSV")));
        assert!(is_text("application/json", None));
        assert!(!is_text("application/pdf", Some("a.pdf")));
        let (short, cut) = text("héllo".as_bytes());
        assert_eq!((short.as_str(), cut), ("héllo", false));
        let long = "é".repeat(TEXT_CHARS + 10);
        let (kept, cut) = text(long.as_bytes());
        assert!(cut);
        assert_eq!(kept.chars().count(), TEXT_CHARS);
    }

    #[test]
    fn mime_parameters_are_dropped() {
        assert_eq!(bare_mime("audio/ogg; codecs=opus"), "audio/ogg");
        assert_eq!(bare_mime(""), "application/octet-stream");
    }
}
