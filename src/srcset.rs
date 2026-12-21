//! Bounded responsive-image candidate selection for `<img srcset>`.
//!
//! This handles common density (`x`) and width (`w`) descriptors. It is not a
//! replacement for the full HTML image-selection algorithm or `<picture>`.

const MAX_SRCSET_BYTES: usize = 64 * 1024;
const MAX_SRCSET_CANDIDATES: usize = 32;
const DEVICE_PIXEL_RATIO: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Descriptor {
    Density(f32),
    Width(u32),
}

#[derive(Clone, Debug, PartialEq)]
struct Candidate {
    url: String,
    descriptor: Descriptor,
}

/// Pick an image URL from the supported `srcset` subset, or return `src` as
/// the fallback when the set is absent, invalid, mixed, or unsupported.
pub fn select_image_source(
    src: Option<&str>,
    srcset: Option<&str>,
    sizes: Option<&str>,
    viewport_width: f32,
) -> Option<String> {
    let fallback = || {
        src.map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let Some(srcset) = srcset.filter(|value| value.len() <= MAX_SRCSET_BYTES) else {
        return fallback();
    };
    let candidates = parse_srcset(srcset);
    if candidates.is_empty() {
        return fallback();
    }

    let has_width = candidates
        .iter()
        .any(|candidate| matches!(candidate.descriptor, Descriptor::Width(_)));
    let has_density = candidates
        .iter()
        .any(|candidate| matches!(candidate.descriptor, Descriptor::Density(_)));
    if has_width && has_density {
        return fallback();
    }
    if sizes.is_some() && !has_width {
        return fallback();
    }

    if has_width {
        let Some(source_size) = source_size(sizes.unwrap_or(""), viewport_width) else {
            return fallback();
        };
        return select_width_candidate(&candidates, source_size);
    }
    // The standard includes `src` as a 1x candidate when width descriptors
    // are not used. Avoid introducing a duplicate when srcset already has 1x.
    let mut density_candidates = candidates
        .into_iter()
        .filter_map(|candidate| match candidate.descriptor {
            Descriptor::Density(density) => Some((candidate.url, density)),
            Descriptor::Width(_) => None,
        })
        .collect::<Vec<_>>();
    if !density_candidates
        .iter()
        .any(|(_, density)| (*density - 1.0).abs() < f32::EPSILON)
    {
        if let Some(src) = src.map(str::trim).filter(|value| !value.is_empty()) {
            density_candidates.insert(0, (src.to_string(), 1.0));
        }
    }
    select_by_density(&density_candidates)
}

fn parse_srcset(input: &str) -> Vec<Candidate> {
    let bytes = input.as_bytes();
    let mut candidates = Vec::new();
    let mut position = 0;
    while position < bytes.len() && candidates.len() < MAX_SRCSET_CANDIDATES {
        while position < bytes.len()
            && (bytes[position].is_ascii_whitespace() || bytes[position] == b',')
        {
            position += 1;
        }
        if position >= bytes.len() {
            break;
        }

        let url_start = position;
        while position < bytes.len() && !bytes[position].is_ascii_whitespace() {
            position += 1;
        }
        let raw_url = &input[url_start..position];
        let trailing_commas = raw_url
            .as_bytes()
            .iter()
            .rev()
            .take_while(|&&byte| byte == b',')
            .count();
        let url = raw_url.trim_end_matches(',');
        if url.is_empty() {
            continue;
        }

        if trailing_commas > 0 {
            // The tokenizer treats a URL ending in a comma as a descriptorless
            // candidate; multiple trailing commas are invalid.
            if trailing_commas == 1 {
                candidates.push(Candidate {
                    url: url.to_string(),
                    descriptor: Descriptor::Density(1.0),
                });
            }
            continue;
        }

        while position < bytes.len() && bytes[position].is_ascii_whitespace() {
            position += 1;
        }
        let descriptor_start = position;
        while position < bytes.len() && bytes[position] != b',' {
            position += 1;
        }
        let descriptor_text = &input[descriptor_start..position];
        if position < bytes.len() {
            position += 1;
        }
        let descriptors = descriptor_text.split_ascii_whitespace().collect::<Vec<_>>();
        let descriptor = match descriptors.as_slice() {
            [] => Some(Descriptor::Density(1.0)),
            [value] => parse_descriptor(value),
            _ => None,
        };
        if let Some(descriptor) = descriptor {
            candidates.push(Candidate {
                url: url.to_string(),
                descriptor,
            });
        }
    }
    candidates
}

fn parse_descriptor(value: &str) -> Option<Descriptor> {
    if let Some(width) = value.strip_suffix('w') {
        if width.is_empty() || !width.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let width = width.parse::<u32>().ok()?;
        return (width > 0).then_some(Descriptor::Width(width));
    }
    if let Some(density) = value.strip_suffix('x') {
        let density = density.parse::<f32>().ok()?;
        return (density.is_finite() && density > 0.0).then_some(Descriptor::Density(density));
    }
    None
}

fn source_size(sizes: &str, viewport_width: f32) -> Option<f32> {
    if sizes.len() > 4096 || !viewport_width.is_finite() || viewport_width < 0.0 {
        return None;
    }
    for clause in split_size_clauses(sizes) {
        let clause = clause.trim();
        if clause.is_empty() {
            continue;
        }
        let lower = clause.to_ascii_lowercase();
        if ["calc(", "min(", "max(", "clamp("]
            .iter()
            .any(|name| lower.contains(name))
        {
            return None;
        }
        let split = clause.rfind(char::is_whitespace);
        let (media, value) = match split {
            Some(index) => (clause[..index].trim(), clause[index..].trim()),
            None => ("", clause),
        };
        if media.is_empty() || crate::css::media_query_list_matches(media, viewport_width) {
            return parse_source_size_value(value, viewport_width);
        }
    }
    // The standard's fallback for an otherwise unmatched or empty source-size
    // list is the viewport width (100vw).
    Some(viewport_width)
}

fn split_size_clauses(input: &str) -> Vec<&str> {
    let mut clauses = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, character) in input.char_indices() {
        match character {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                clauses.push(&input[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    clauses.push(&input[start..]);
    clauses
}

fn parse_source_size_value(value: &str, viewport_width: f32) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    let (number, multiplier) = if let Some(number) = value.strip_suffix("px") {
        (number, 1.0)
    } else if let Some(number) = value.strip_suffix("vw") {
        (number, viewport_width / 100.0)
    } else if let Some(number) = value.strip_suffix("rem") {
        (number, 16.0)
    } else if let Some(number) = value.strip_suffix("em") {
        (number, 16.0)
    } else if value == "0" {
        return Some(0.0);
    } else {
        return None;
    };
    let number = number.trim().parse::<f32>().ok()?;
    let result = number * multiplier;
    (number >= 0.0 && result.is_finite()).then_some(result)
}

fn select_width_candidate(candidates: &[Candidate], source_size: f32) -> Option<String> {
    let candidates = candidates
        .iter()
        .filter_map(|candidate| match candidate.descriptor {
            Descriptor::Width(width) => Some((candidate.url.as_str(), width as f32)),
            Descriptor::Density(_) => None,
        })
        .collect::<Vec<_>>();
    select_by_density(
        &candidates
            .iter()
            .map(|(url, width)| {
                let density = if source_size == 0.0 {
                    f32::INFINITY
                } else {
                    *width / source_size
                };
                ((*url).to_string(), density)
            })
            .collect::<Vec<_>>(),
    )
}

fn select_by_density(candidates: &[(String, f32)]) -> Option<String> {
    candidates
        .iter()
        .filter(|(_, density)| *density >= DEVICE_PIXEL_RATIO)
        .min_by(|(_, left), (_, right)| left.total_cmp(right))
        .or_else(|| {
            candidates
                .iter()
                .max_by(|(_, left), (_, right)| left.total_cmp(right))
        })
        .map(|(url, _)| url.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn density_candidates_choose_the_smallest_source_at_or_above_one_x() {
        assert_eq!(
            select_image_source(
                Some("fallback.jpg"),
                Some("small.jpg 1x, medium.jpg 1.5x, large.jpg 2x"),
                None,
                800.0,
            ),
            Some("small.jpg".into())
        );
        assert_eq!(
            select_image_source(Some("small.jpg"), Some("large.jpg 2x"), None, 800.0),
            Some("small.jpg".into())
        );
    }

    #[test]
    fn width_candidates_use_sizes_and_viewport_media_conditions() {
        assert_eq!(
            select_image_source(
                Some("fallback.jpg"),
                Some("small.jpg 400w, medium.jpg 800w, large.jpg 1600w"),
                Some("50vw"),
                800.0,
            ),
            Some("small.jpg".into())
        );
        assert_eq!(
            select_image_source(
                None,
                Some("small.jpg 320w, large.jpg 800w"),
                Some("(max-width: 600px) 100vw, 25vw"),
                800.0,
            ),
            Some("small.jpg".into())
        );
    }

    #[test]
    fn invalid_or_unsupported_candidate_sets_use_the_src_fallback() {
        assert_eq!(
            select_image_source(Some("fallback.jpg"), Some("small.jpg 400w"), None, 800.0),
            Some("small.jpg".into())
        );
        assert_eq!(
            select_image_source(
                Some("fallback.jpg"),
                Some("small.jpg 1x, large.jpg 2x"),
                Some("100vw"),
                800.0,
            ),
            Some("fallback.jpg".into())
        );
        assert_eq!(
            select_image_source(
                Some("fallback.jpg"),
                Some("candidate.jpg"),
                Some("100vw"),
                800.0,
            ),
            Some("fallback.jpg".into())
        );
        assert_eq!(
            select_image_source(
                Some("fallback.jpg"),
                Some("small.jpg 400w, large.jpg 2x"),
                Some("100vw"),
                800.0,
            ),
            Some("fallback.jpg".into())
        );
        assert_eq!(
            select_image_source(
                Some("fallback.jpg"),
                Some("small.jpg 400w"),
                Some("calc(100vw - 2rem)"),
                800.0,
            ),
            Some("fallback.jpg".into())
        );
    }

    #[test]
    fn candidate_parser_preserves_commas_in_data_urls_and_descriptorless_sources() {
        assert_eq!(
            select_image_source(
                None,
                Some("data:image/png;base64,AAAA 1x, fallback.png 2x"),
                None,
                800.0,
            ),
            Some("data:image/png;base64,AAAA".into())
        );
        assert_eq!(
            select_image_source(None, Some("one.png, two.png 2x"), None, 800.0),
            Some("one.png".into())
        );
    }

    #[test]
    fn source_size_clauses_split_commas_outside_parentheses() {
        assert_eq!(
            split_size_clauses("(min-width: 600px) 50vw, 100vw"),
            ["(min-width: 600px) 50vw", " 100vw"]
        );
        assert_eq!(
            source_size("(min-width: 600px) 50vw, 100vw", 800.0),
            Some(400.0)
        );
        assert_eq!(
            source_size("(min-width: 900px) 50vw, 100vw", 800.0),
            Some(800.0)
        );
    }
}
