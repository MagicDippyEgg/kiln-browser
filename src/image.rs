use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

pub const MAX_IMAGE_WIDTH: u32 = 4096;
pub const MAX_IMAGE_HEIGHT: u32 = 4096;
pub const MAX_IMAGE_PIXELS: u64 = 16_777_216;
pub const MAX_RGBA_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_ENCODED_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_DECODER_ALLOC: u64 = 128 * 1024 * 1024;
#[cfg_attr(not(test), allow(dead_code))]
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

use crate::model::NodeId;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// Device pixels per CSS pixel. 1 for raster formats; SVGs are rasterized
    /// at a higher density so they stay sharp when scaled up.
    pub density: f32,
    /// Straight-alpha RGBA8 pixels in row-major order.
    pub rgba: Vec<u8>,
}

/// Each `<img>` node is present, with `None` for an unavailable or rejected resource.
impl DecodedImage {
    /// Intrinsic width in CSS pixels.
    pub fn css_width(&self) -> f32 {
        self.width as f32 / self.density.max(f32::EPSILON)
    }

    /// Intrinsic height in CSS pixels.
    pub fn css_height(&self) -> f32 {
        self.height as f32 / self.density.max(f32::EPSILON)
    }
}

pub type ImageMap = HashMap<NodeId, Option<Arc<DecodedImage>>>;

/// Background images share the page's `ImageMap`, keyed by the element's id
/// with this high bit set so they never collide with `<img>` entries.
pub const BACKGROUND_KEY_BIT: usize = 1 << (usize::BITS - 2);

pub fn background_key(id: NodeId) -> NodeId {
    id | BACKGROUND_KEY_BIT
}

pub const MASK_KEY_BIT: usize = 1 << (usize::BITS - 3);

/// Key for an element's CSS mask image in the page's `ImageMap`.
pub fn mask_key(id: NodeId) -> NodeId {
    id | MASK_KEY_BIT
}

/// Decode one static image after applying independent format, dimension, pixel, and output-size caps.
pub fn decode_static(
    bytes: &[u8],
    content_type: Option<&str>,
    remaining_page_bytes: usize,
) -> Result<DecodedImage, String> {
    if bytes.is_empty() {
        return Err("empty image response".into());
    }
    if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
        return Err("encoded image exceeds the supported byte limit".into());
    }
    if remaining_page_bytes == 0 {
        return Err("page image memory budget exhausted".into());
    }
    if crate::svg::looks_like_svg(bytes, content_type) {
        let image = crate::svg::rasterize_dense(bytes, 3.0)?;
        if image.rgba.len() > remaining_page_bytes {
            return Err("page image memory budget exhausted".into());
        }
        return Ok(image);
    }

    let probe = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("cannot inspect image signature: {e}"))?;
    let format = probe
        .format()
        .ok_or_else(|| "unrecognized image signature".to_string())?;
    if !matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::WebP
            | ImageFormat::Gif
            | ImageFormat::Ico
            | ImageFormat::Bmp
    ) {
        return Err("unsupported image format".into());
    }
    // Like browsers, trust the image's own signature over a mislabelled
    // Content-Type (favicons in particular are served under many types), but
    // still refuse responses that declare a clearly non-image type.
    if let Some(declared) = content_type.and_then(media_type) {
        if !(declared.starts_with("image/")
            || declared == "application/octet-stream"
            || declared.is_empty())
        {
            return Err("unsupported image Content-Type".into());
        }
    }

    match format {
        ImageFormat::WebP => {
            let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
                .map_err(|e| format!("invalid WebP image: {e}"))?;
            if decoder.has_animation() {
                return Err("animated WebP is not supported".into());
            }
        }
        _ => {}
    }

    let (width, height) = probe
        .into_dimensions()
        .map_err(|e| format!("cannot read image dimensions: {e}"))?;
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    if width == 0
        || height == 0
        || width > MAX_IMAGE_WIDTH
        || height > MAX_IMAGE_HEIGHT
        || pixels > MAX_IMAGE_PIXELS
    {
        return Err("image dimensions exceed the supported limit".into());
    }
    let output_bytes = pixels
        .checked_mul(4)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| "decoded image size overflow".to_string())?;
    if output_bytes > MAX_RGBA_BYTES || output_bytes > remaining_page_bytes {
        return Err("decoded image exceeds the available memory budget".into());
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_WIDTH);
    limits.max_image_height = Some(MAX_IMAGE_HEIGHT);
    // Decoder allocation limits are best-effort in some codecs; checked dimensions above are the
    // independent hard bound for Kiln's retained RGBA output.
    limits.max_alloc = Some(MAX_DECODER_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|e| format!("image decode failed: {e}"))?;
    let rgba = into_rgba8(decoded);
    if rgba.dimensions() != (width, height) || rgba.as_raw().len() != output_bytes {
        return Err("decoder returned inconsistent image dimensions".into());
    }
    Ok(DecodedImage {
        density: 1.0,
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

fn into_rgba8(image: DynamicImage) -> image::RgbaImage {
    image.into_rgba8()
}

fn media_type(value: &str) -> Option<String> {
    let value = value.split(';').next()?.trim().to_ascii_lowercase();
    (!value.is_empty()).then_some(value)
}

/// APNG control chunks precede IDAT by specification; scan the complete bounded encoded header.
#[cfg_attr(not(test), allow(dead_code))]
fn png_has_animation_control(bytes: &[u8]) -> bool {
    if !bytes.starts_with(PNG_SIGNATURE) {
        return false;
    }
    let mut offset = PNG_SIGNATURE.len();
    while offset < bytes.len() {
        let Some(header_end) = offset.checked_add(8) else {
            return false;
        };
        if header_end > bytes.len() {
            return false;
        }
        let chunk_len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..header_end];
        if matches!(chunk_type, b"acTL" | b"fcTL" | b"fdAT") {
            return true;
        }
        if chunk_type == b"IDAT" || chunk_type == b"IEND" {
            return false;
        }
        let Some(next) = header_end
            .checked_add(chunk_len)
            .and_then(|n| n.checked_add(4))
        else {
            return false;
        };
        if next > bytes.len() {
            return false;
        }
        offset = next;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{
        codecs::gif::GifEncoder, codecs::jpeg::JpegEncoder, codecs::png::PngEncoder,
        codecs::webp::WebPEncoder,
    };
    use image::{ExtendedColorType, Frame, ImageEncoder, RgbaImage};
    use std::io::Cursor;

    fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        PngEncoder::new(&mut bytes)
            .write_image(rgba, width, height, ExtendedColorType::Rgba8)
            .unwrap();
        bytes.into_inner()
    }

    fn jpeg(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        JpegEncoder::new_with_quality(&mut bytes, 95)
            .encode(rgb, width, height, ExtendedColorType::Rgb8)
            .unwrap();
        bytes.into_inner()
    }

    fn webp(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        WebPEncoder::new_lossless(&mut bytes)
            .encode(rgba, width, height, ExtendedColorType::Rgba8)
            .unwrap();
        bytes.into_inner()
    }

    fn gif(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        GifEncoder::new(&mut bytes)
            .encode(rgba, width, height, ExtendedColorType::Rgba8)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn decodes_png_jpeg_webp_and_gif_with_intrinsic_dimensions() {
        let p = decode_static(
            &png(2, 1, &[255, 0, 0, 255, 0, 255, 0, 128]),
            Some("image/png"),
            MAX_RGBA_BYTES,
        )
        .unwrap();
        assert_eq!((p.width, p.height), (2, 1));
        assert_eq!(&p.rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&p.rgba[4..], &[0, 255, 0, 128]);

        let j = decode_static(
            &jpeg(2, 1, &[255, 0, 0, 0, 255, 0]),
            Some("image/jpeg; q=1"),
            MAX_RGBA_BYTES,
        )
        .unwrap();
        assert_eq!((j.width, j.height), (2, 1));
        assert_eq!(j.rgba.len(), 8);

        let w = decode_static(
            &webp(2, 1, &[0, 0, 255, 255, 255, 255, 0, 255]),
            Some("image/webp"),
            MAX_RGBA_BYTES,
        )
        .unwrap();
        assert_eq!((w.width, w.height), (2, 1));
        assert_eq!(w.rgba.len(), 8);

        let g = decode_static(
            &gif(2, 1, &[255, 0, 0, 255, 0, 255, 0, 255]),
            Some("image/gif"),
            MAX_RGBA_BYTES,
        )
        .unwrap();
        assert_eq!((g.width, g.height), (2, 1));
        assert_eq!(&g.rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&g.rgba[4..], &[0, 255, 0, 255]);
    }

    #[test]
    fn animated_gif_is_decoded_as_its_first_static_frame() {
        let red = RgbaImage::from_raw(1, 1, vec![255, 0, 0, 255]).unwrap();
        let blue = RgbaImage::from_raw(1, 1, vec![0, 0, 255, 255]).unwrap();
        let mut bytes = Cursor::new(Vec::new());
        GifEncoder::new(&mut bytes)
            .encode_frames([Frame::new(red), Frame::new(blue)])
            .unwrap();

        let decoded = decode_static(bytes.get_ref(), Some("image/gif"), MAX_RGBA_BYTES).unwrap();
        assert_eq!((decoded.width, decoded.height), (1, 1));
        assert_eq!(decoded.rgba, [255, 0, 0, 255]);
    }

    #[test]
    fn sniffs_mislabelled_images_but_rejects_non_image_types_and_empty_input() {
        // A mislabelled image type is sniffed from the bytes, as browsers do.
        assert_eq!(
            decode_static(&png(1, 1, &[1, 2, 3, 255]), Some("image/jpeg"), MAX_RGBA_BYTES)
                .unwrap()
                .rgba,
            [1, 2, 3, 255]
        );
        assert!(decode_static(&png(1, 1, &[1, 2, 3, 255]), Some("image/x-icon"), MAX_RGBA_BYTES).is_ok());
        assert!(decode_static(
            &png(1, 1, &[1, 2, 3, 255]),
            Some("text/html"),
            MAX_RGBA_BYTES
        )
        .unwrap_err()
        .contains("unsupported image Content-Type"));
        assert!(decode_static(&[], None, MAX_RGBA_BYTES).is_err());
        assert!(decode_static(b"not an image", None, MAX_RGBA_BYTES).is_err());
    }

    #[test]
    fn rejects_images_over_dimension_or_page_memory_limits() {
        let too_wide = png(
            MAX_IMAGE_WIDTH + 1,
            1,
            &vec![255; (MAX_IMAGE_WIDTH as usize + 1) * 4],
        );
        assert!(decode_static(&too_wide, Some("image/png"), MAX_RGBA_BYTES)
            .unwrap_err()
            .contains("dimensions exceed"));
        let tiny = png(2, 1, &[0; 8]);
        assert!(decode_static(&tiny, Some("image/png"), 7)
            .unwrap_err()
            .contains("memory budget"));
    }

    #[test]
    fn animated_png_shows_its_default_image() {
        let mut animated = png(1, 1, &[255, 0, 0, 255]);
        // An acTL chunk marks the PNG as animated; Kiln shows the default image
        // (the first frame) instead of refusing it. The detector still sees it.
        let chunk = [
            0, 0, 0, 8, b'a', b'c', b'T', b'L', 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        animated.splice(33..33, chunk);
        assert!(png_has_animation_control(&animated));
        assert!(!png_has_animation_control(&png(1, 1, &[255, 0, 0, 255])));
    }
}
