//! Images a person attaches, made ready for a model.

use crate::model::ContentPart;
use std::io::Cursor;

/// Anthropic takes 5 MB per image once it is base64, which is this many
/// raw bytes, and it is the smallest limit among the providers zorp talks to.
const MAX_BYTES: usize = 3_700_000;
/// Anthropic refuses an image with a longer side than this.
const MAX_SIDE: u32 = 8_000;
/// What an image over either limit is scaled down to fit.
const SCALED_SIDE: u32 = 2_048;

/// The type of an image, read from its first bytes. A file name and a
/// browser's MIME type are both claims; this is what the file is.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// The image part for `bytes`, or `None` when they are not an image a model
/// can be sent. An oversized PNG or JPEG is scaled down; an oversized GIF or
/// WebP is left out, because this build has no decoder for them, and the
/// model still has the file's path.
pub fn image_part(bytes: Vec<u8>) -> Option<ContentPart> {
    let mime = sniff_image(&bytes)?;
    let side = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .map_or(0, |(w, h)| w.max(h));
    if bytes.len() <= MAX_BYTES && side <= MAX_SIDE {
        return Some(ContentPart::Image {
            data: bytes,
            mime_type: mime.into(),
        });
    }
    // JPEG has no alpha channel, so the pixels go to RGB first.
    let small = image::load_from_memory(&bytes)
        .ok()?
        .thumbnail(SCALED_SIDE, SCALED_SIDE)
        .to_rgb8();
    let mut out = Vec::new();
    small
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .ok()?;
    Some(ContentPart::Image {
        data: out,
        mime_type: "image/jpeg".into(),
    })
}

/// Whether a provider's error says it will not take the images in a request.
///
/// Read from the text, because no provider has a code for it. Only statuses
/// that mean "this request is wrong" count, so a rate limit or a bad key on
/// a model with "vision" in its name is not mistaken for one.
pub(crate) fn refuses_images(error: &str) -> bool {
    let Some((_, rest)) = error.split_once("status code ") else {
        return false;
    };
    let status = rest.get(..3).unwrap_or_default();
    if status == "413" {
        return true;
    }
    let said = rest.to_ascii_lowercase();
    // 500 is what llama.cpp and Ollama answer.
    ["400", "404", "415", "422", "500", "501"].contains(&status)
        && ["image", "vision", "multimodal", "multi-modal"]
            .iter()
            .any(|word| said.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::RgbaImage::new(w, h)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn the_type_comes_from_the_bytes() {
        assert_eq!(sniff_image(&png(1, 1)), Some("image/png"));
        assert_eq!(sniff_image(b"\xff\xd8\xff\xe0rest"), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WAVEfmt "), None);
        assert_eq!(sniff_image(b"%PDF-1.7"), None);
        assert_eq!(sniff_image(b"<svg onload=alert(1)>"), None);
        assert_eq!(sniff_image(b""), None);
    }

    #[test]
    fn a_small_image_goes_as_it_is_and_an_oversized_one_is_scaled_down() {
        let small = png(4, 4);
        assert_eq!(
            image_part(small.clone()),
            Some(ContentPart::Image {
                data: small,
                mime_type: "image/png".into()
            })
        );
        // Few bytes, too many pixels: a long screenshot.
        let Some(ContentPart::Image { data, mime_type }) = image_part(png(10, 9_000)) else {
            panic!("a tall image was dropped");
        };
        assert_eq!(mime_type, "image/jpeg");
        let (w, h) = image::load_from_memory(&data)
            .map(|i| (i.width(), i.height()))
            .unwrap();
        assert!(w.max(h) <= SCALED_SIDE);
        assert_eq!(image_part(b"%PDF-1.7".to_vec()), None);
    }

    #[test]
    fn a_refusal_for_images_is_told_from_other_errors() {
        for yes in [
            "u: status code 404: No endpoints found that support image input",
            "u: status code 400: unknown variant `image_url`, expected `text`",
            "u: status code 500: image input is not supported - hint: provide the mmproj",
            "u: status code 400: m is not a multimodal model",
            "u: status code 413: too large",
        ] {
            assert!(refuses_images(yes), "{yes}");
        }
        for no in [
            "u: status code 429: vision-model is rate limited",
            "u: status code 401: no key for image-model",
            "u: status code 400: bad temperature",
            "connection refused: image",
        ] {
            assert!(!refuses_images(no), "{no}");
        }
    }
}
