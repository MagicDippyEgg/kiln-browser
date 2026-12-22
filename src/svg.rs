//! SVG images: `<img src="*.svg">`, CSS `url(*.svg)` backgrounds and inline
//! `<svg>` elements.
//!
//! Like raster formats, SVG is handled as an image codec: `resvg` turns the
//! SVG document into pixels, and Kiln's own layout and painter place them.
//! Text inside SVG is not rendered (resvg is built without its font stack).

use crate::image::DecodedImage;
use crate::model::{Document, NodeId, NodeKind};
use resvg::{tiny_skia, usvg};

/// Largest raster Kiln will produce for one SVG, per side.
const MAX_SVG_SIDE: f32 = 2048.0;
/// Encoded SVG size cap.
const MAX_SVG_BYTES: usize = 2 * 1024 * 1024;

/// True if the bytes look like an SVG document.
pub fn looks_like_svg(bytes: &[u8], content_type: Option<&str>) -> bool {
    if content_type.is_some_and(|t| t.trim().to_ascii_lowercase().starts_with("image/svg+xml")) {
        return true;
    }
    let head = &bytes[..bytes.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    (text.starts_with("<?xml") || text.starts_with("<!--") || text.starts_with("<svg") || text.starts_with("<!DOCTYPE svg"))
        && text.contains("<svg")
}

/// Rasterize SVG bytes. `target` is the CSS pixel size to render at when the
/// layout size is already known; otherwise the SVG's own size is used.
pub fn rasterize(bytes: &[u8], target: Option<(f32, f32)>) -> Result<DecodedImage, String> {
    if bytes.len() > MAX_SVG_BYTES {
        return Err("SVG exceeds the supported byte limit".into());
    }
    let options = usvg::Options {
        // Never read local files or follow external references.
        resources_dir: None,
        ..usvg::Options::default()
    };
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _, _| None),
        },
        ..usvg::Resolvers::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options, &resolvers)
        .map_err(|e| format!("invalid SVG: {e}"))?;
    let natural = tree.size();
    let (nw, nh) = (natural.width().max(1.0), natural.height().max(1.0));
    let (mut w, mut h) = match target {
        Some((w, h)) if w > 0.0 && h > 0.0 => (w, h),
        Some((w, _)) if w > 0.0 => (w, w * nh / nw),
        Some((_, h)) if h > 0.0 => (h * nw / nh, h),
        _ => (nw, nh),
    };
    let scale_down = (MAX_SVG_SIDE / w.max(h)).min(1.0);
    w = (w * scale_down).round().max(1.0);
    h = (h * scale_down).round().max(1.0);
    let mut pixmap = tiny_skia::Pixmap::new(w as u32, h as u32)
        .ok_or_else(|| "SVG raster too large".to_string())?;
    let transform = tiny_skia::Transform::from_scale(w / nw, h / nh);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut rgba = Vec::with_capacity((w * h * 4.0) as usize);
    for pixel in pixmap.pixels() {
        let c = pixel.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Ok(DecodedImage { width: w as u32, height: h as u32, density: 1.0, rgba })
}

/// Rasterize at `density` device pixels per CSS pixel of the SVG's natural
/// size (capped), recording the density so layout keeps the CSS size.
pub fn rasterize_dense(bytes: &[u8], density: f32) -> Result<DecodedImage, String> {
    let natural = rasterize_size(bytes)?;
    let density = density.min(MAX_SVG_SIDE / natural.0.max(natural.1).max(1.0)).max(0.05);
    let mut image = rasterize(bytes, Some((natural.0 * density, natural.1 * density)))?;
    image.density = image.width as f32 / natural.0.max(1.0);
    Ok(image)
}

fn rasterize_size(bytes: &[u8]) -> Result<(f32, f32), String> {
    let tree = usvg::Tree::from_data(bytes, &usvg::Options { resources_dir: None, ..usvg::Options::default() }, &usvg::Resolvers::default())
        .map_err(|e| format!("invalid SVG: {e}"))?;
    Ok((tree.size().width().max(1.0), tree.size().height().max(1.0)))
}

/// SVG element names that HTML parsing lowercases; XML needs their real case.
const SVG_TAGS: &[&str] = &[
    "altGlyph", "altGlyphDef", "altGlyphItem", "animateColor", "animateMotion", "animateTransform",
    "clipPath", "feBlend", "feColorMatrix", "feComponentTransfer", "feComposite",
    "feConvolveMatrix", "feDiffuseLighting", "feDisplacementMap", "feDistantLight",
    "feDropShadow", "feFlood", "feFuncA", "feFuncB", "feFuncG", "feFuncR", "feGaussianBlur",
    "feImage", "feMerge", "feMergeNode", "feMorphology", "feOffset", "fePointLight",
    "feSpecularLighting", "feSpotLight", "feTile", "feTurbulence", "foreignObject", "glyphRef",
    "linearGradient", "radialGradient", "textPath",
];

/// SVG attribute names that HTML parsing lowercases.
const SVG_ATTRS: &[&str] = &[
    "attributeName", "attributeType", "baseFrequency", "baseProfile", "calcMode", "clipPathUnits",
    "diffuseConstant", "edgeMode", "filterUnits", "glyphRef", "gradientTransform",
    "gradientUnits", "kernelMatrix", "kernelUnitLength", "keyPoints", "keySplines", "keyTimes",
    "lengthAdjust", "limitingConeAngle", "markerHeight", "markerUnits", "markerWidth",
    "maskContentUnits", "maskUnits", "numOctaves", "pathLength", "patternContentUnits",
    "patternTransform", "patternUnits", "pointsAtX", "pointsAtY", "pointsAtZ", "preserveAlpha",
    "preserveAspectRatio", "primitiveUnits", "refX", "refY", "repeatCount", "repeatDur",
    "requiredExtensions", "requiredFeatures", "specularConstant", "specularExponent",
    "spreadMethod", "startOffset", "stdDeviation", "stitchTiles", "surfaceScale",
    "systemLanguage", "tableValues", "targetX", "targetY", "textLength", "viewBox", "viewTarget",
    "xChannelSelector", "yChannelSelector", "zoomAndPan",
];

fn fix_case<'a>(name: &'a str, table: &[&'static str]) -> std::borrow::Cow<'a, str> {
    table
        .iter()
        .find(|real| real.eq_ignore_ascii_case(name))
        .map(|real| std::borrow::Cow::Borrowed(*real))
        .unwrap_or(std::borrow::Cow::Borrowed(name))
}

fn escape(text: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Serialize an inline `<svg>` subtree as a standalone SVG document.
/// `color` (0xRRGGBB) resolves `currentColor`, inherited from the page.
pub fn serialize_inline(doc: &Document, root: NodeId, color: u32) -> String {
    let mut out = String::new();
    write_node(doc, root, true, color, &mut out, 0);
    out
}

fn write_node(doc: &Document, id: NodeId, is_root: bool, color: u32, out: &mut String, depth: usize) {
    if depth > 64 || out.len() > MAX_SVG_BYTES {
        return;
    }
    let Some(node) = doc.nodes.get(id) else { return };
    match &node.kind {
        NodeKind::Text(text) => out.push_str(&escape(text, false)),
        NodeKind::Element { tag } => {
            let tag = fix_case(tag, SVG_TAGS);
            out.push('<');
            out.push_str(&tag);
            let mut has_xmlns = false;
            let mut has_xlink = false;
            for (key, value) in &node.attrs {
                if key == "xmlns" {
                    has_xmlns = true;
                }
                if key == "xmlns:xlink" {
                    has_xlink = true;
                }
                out.push(' ');
                out.push_str(&fix_case(key, SVG_ATTRS));
                out.push_str("=\"");
                out.push_str(&escape(value, true));
                out.push('"');
            }
            if is_root {
                if !has_xmlns {
                    out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
                }
                if !has_xlink {
                    out.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
                }
                if node.attrs.iter().all(|(k, _)| k != "color") {
                    out.push_str(&format!(" color=\"#{:06x}\"", color & 0x00ff_ffff));
                }
            }
            if node.children.is_empty() {
                out.push_str("/>");
                return;
            }
            out.push('>');
            for &child in &node.children {
                write_node(doc, child, false, color, out, depth + 1);
            }
            out.push_str("</");
            out.push_str(&tag);
            out.push('>');
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizes_a_simple_svg_at_its_natural_and_target_sizes() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="20"><rect width="10" height="20" fill="#ff0000"/></svg>"##;
        assert!(looks_like_svg(svg, None));
        let image = rasterize(svg, None).unwrap();
        assert_eq!((image.width, image.height), (10, 20));
        assert_eq!(&image.rgba[..4], &[255, 0, 0, 255]);
        let scaled = rasterize(svg, Some((30.0, 0.0))).unwrap();
        assert_eq!((scaled.width, scaled.height), (30, 60));
    }

    #[test]
    fn inline_svg_restores_camel_case_and_current_color() {
        let doc = crate::html::parse(
            r#"<svg viewbox="0 0 4 4" width="4" height="4"><path d="M0 0H4V4H0Z" fill="currentColor"/></svg>"#,
        );
        let svg = doc.elements_by_tag("svg")[0];
        let markup = serialize_inline(&doc, svg, 0x0000ff);
        assert!(markup.contains("viewBox=\"0 0 4 4\""), "{markup}");
        let image = rasterize(markup.as_bytes(), None).unwrap();
        assert_eq!(&image.rgba[..4], &[0, 0, 255, 255]);
    }
}
