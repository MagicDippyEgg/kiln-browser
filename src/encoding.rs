use encoding_rs::{Encoding, UTF_8};

const META_SCAN_LIMIT: usize = 1024;

/// Decode a complete HTML byte stream using BOM, transport metadata, a bounded
/// HTML meta prescan, then UTF-8 as the default.
pub fn decode_html(bytes: &[u8], content_type: Option<&str>) -> String {
    decode_document(bytes, content_type, true)
}

/// Decode plain text using its transport charset or BOM, defaulting to UTF-8.
pub fn decode_plain_text(bytes: &[u8], content_type: Option<&str>) -> String {
    decode_document(bytes, content_type, false)
}

/// Decode a complete stylesheet byte stream using its protocol charset, a
/// leading CSS `@charset` declaration, then UTF-8; BOM sniffing is automatic.
pub fn decode_stylesheet(bytes: &[u8], content_type: Option<&str>) -> String {
    let encoding = content_type
        .and_then(charset_parameter)
        .and_then(Encoding::for_label)
        .or_else(|| css_charset(bytes))
        .unwrap_or(UTF_8);
    encoding.decode(bytes).0.into_owned()
}

fn decode_document(bytes: &[u8], content_type: Option<&str>, scan_meta: bool) -> String {
    let encoding = Encoding::for_bom(bytes)
        .map(|(encoding, _)| encoding)
        .or_else(|| {
            content_type
                .and_then(charset_parameter)
                .and_then(Encoding::for_label)
        })
        .or_else(|| scan_meta.then(|| meta_encoding(bytes)).flatten())
        .unwrap_or(UTF_8);
    encoding.decode(bytes).0.into_owned()
}

fn css_charset(bytes: &[u8]) -> Option<&'static Encoding> {
    let limit = bytes.len().min(META_SCAN_LIMIT);
    let bom_length = Encoding::for_bom(bytes).map_or(0, |(_, length)| length);
    let prefix = bytes.get(bom_length..limit)?;
    let declaration = b"@charset \"";
    if !prefix.starts_with(declaration) {
        return None;
    }
    let label_start = declaration.len();
    let quote = prefix[label_start..]
        .iter()
        .position(|&byte| byte == b'"')?
        + label_start;
    if prefix.get(quote + 1) != Some(&b';') {
        return None;
    }
    let label = &prefix[label_start..quote];
    if !label
        .iter()
        .all(|byte| *byte <= 0x21 || (0x23..=0x7f).contains(byte))
    {
        return None;
    }
    Encoding::for_label(label)
}

fn charset_parameter(value: &str) -> Option<&[u8]> {
    value.split(';').skip(1).find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case("charset") {
            return None;
        }
        let label = value.trim().trim_matches('"').trim_matches('\'').trim();
        (!label.is_empty() && label.is_ascii()).then_some(label.as_bytes())
    })
}

fn meta_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let bytes = &bytes[..bytes.len().min(META_SCAN_LIMIT)];
    let mut pos = 0;
    while pos < bytes.len() {
        let Some(offset) = bytes[pos..].iter().position(|&byte| byte == b'<') else {
            break;
        };
        pos += offset;

        if bytes[pos..].starts_with(b"<!--") {
            pos = bytes[pos + 4..]
                .windows(3)
                .position(|window| window == b"-->")
                .map_or(bytes.len(), |end| pos + 4 + end + 3);
            continue;
        }

        let mut tag_start = pos + 1;
        let closing = bytes.get(tag_start) == Some(&b'/');
        if closing {
            tag_start += 1;
        }
        if !bytes.get(tag_start).is_some_and(u8::is_ascii_alphabetic) {
            pos += 1;
            continue;
        }
        let mut tag_end = tag_start;
        while bytes
            .get(tag_end)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        {
            tag_end += 1;
        }
        let tag_name = &bytes[tag_start..tag_end];
        let attributes = if closing {
            Vec::new()
        } else {
            parse_attributes(bytes, tag_end).0
        };
        let end = if closing {
            find_tag_end(bytes, tag_end)
        } else {
            parse_attributes(bytes, tag_end).1
        };

        if !closing && tag_name.eq_ignore_ascii_case(b"meta") {
            let direct = attributes
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(b"charset"))
                .and_then(|(_, value)| encoding_label(value));
            if direct.is_some() {
                return direct;
            }
            let is_content_type_pragma = attributes.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case(b"http-equiv")
                    && value.eq_ignore_ascii_case(b"content-type")
            });
            if is_content_type_pragma {
                if let Some((_, content)) = attributes
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(b"content"))
                {
                    if let Some(label) = std::str::from_utf8(content)
                        .ok()
                        .and_then(charset_parameter)
                    {
                        if let Some(encoding) = encoding_from_label(label, true) {
                            return Some(encoding);
                        }
                    }
                }
            }
        }

        if closing {
            pos = end;
            continue;
        }
        if tag_name.eq_ignore_ascii_case(b"plaintext") {
            break;
        }
        if is_raw_text_element(tag_name) {
            pos = find_raw_text_end(bytes, end, tag_name);
        } else {
            pos = end;
        }
    }
    None
}

type ByteAttribute<'a> = (&'a [u8], &'a [u8]);

fn parse_attributes(bytes: &[u8], mut pos: usize) -> (Vec<ByteAttribute<'_>>, usize) {
    let mut attributes = Vec::new();
    while pos < bytes.len() {
        while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        match bytes.get(pos) {
            Some(b'>') => return (attributes, pos + 1),
            Some(b'/') if bytes.get(pos + 1) == Some(&b'>') => return (attributes, pos + 2),
            None => return (attributes, bytes.len()),
            _ => {}
        }
        let name_start = pos;
        while bytes
            .get(pos)
            .is_some_and(|byte| !byte.is_ascii_whitespace() && !matches!(byte, b'=' | b'>' | b'/'))
        {
            pos += 1;
        }
        if name_start == pos {
            pos += 1;
            continue;
        }
        let name = &bytes[name_start..pos];
        while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        let mut value = &bytes[pos..pos];
        if bytes.get(pos) == Some(&b'=') {
            pos += 1;
            while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
                pos += 1;
            }
            if let Some(&quote @ (b'\'' | b'"')) = bytes.get(pos) {
                pos += 1;
                let start = pos;
                while bytes.get(pos).is_some_and(|byte| *byte != quote) {
                    pos += 1;
                }
                value = &bytes[start..pos];
                if pos < bytes.len() {
                    pos += 1;
                }
            } else {
                let start = pos;
                while bytes
                    .get(pos)
                    .is_some_and(|byte| !byte.is_ascii_whitespace() && *byte != b'>')
                {
                    pos += 1;
                }
                value = &bytes[start..pos];
            }
        }
        if !attributes
            .iter()
            .any(|(old_name, _)| old_name.eq_ignore_ascii_case(name))
        {
            attributes.push((name, value));
        }
    }
    (attributes, bytes.len())
}

fn find_tag_end(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        if bytes[pos] == b'>' {
            return pos + 1;
        }
        pos += 1;
    }
    bytes.len()
}

fn find_raw_text_end(bytes: &[u8], from: usize, tag_name: &[u8]) -> usize {
    let mut pos = from;
    while pos < bytes.len() {
        let Some(offset) = bytes[pos..].iter().position(|&byte| byte == b'<') else {
            return bytes.len();
        };
        pos += offset;
        if bytes.get(pos + 1) == Some(&b'/') {
            let name_start = pos + 2;
            let name_end = name_start.saturating_add(tag_name.len());
            if bytes
                .get(name_start..name_end)
                .is_some_and(|name| name.eq_ignore_ascii_case(tag_name))
                && bytes
                    .get(name_end)
                    .is_some_and(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'))
            {
                return find_tag_end(bytes, name_end);
            }
        }
        pos += 1;
    }
    bytes.len()
}

fn is_raw_text_element(tag: &[u8]) -> bool {
    [
        b"script".as_slice(),
        b"style",
        b"title",
        b"textarea",
        b"xmp",
        b"iframe",
        b"noembed",
        b"noframes",
    ]
    .iter()
    .any(|name| tag.eq_ignore_ascii_case(name))
}

fn encoding_label(label: &[u8]) -> Option<&'static Encoding> {
    if !label.is_ascii() {
        return None;
    }
    encoding_from_label(label, true)
}

fn encoding_from_label(label: &[u8], meta_declaration: bool) -> Option<&'static Encoding> {
    let encoding = Encoding::for_label(label)?;
    if encoding.name().eq_ignore_ascii_case("replacement") {
        return None;
    }
    if meta_declaration && matches!(encoding.name(), "UTF-16LE" | "UTF-16BE") {
        return Some(UTF_8);
    }
    Some(encoding)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_utf8_and_replaces_invalid_sequences() {
        assert_eq!(decode_html("café".as_bytes(), None), "café");
        assert_eq!(decode_html(b"bad\xff", None), "bad\u{fffd}");
    }

    #[test]
    fn bom_overrides_transport_charset_and_is_removed() {
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend("café".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(
            decode_html(&bytes, Some("text/html; charset=windows-1252")),
            "café"
        );
    }

    #[test]
    fn windows_1252_meta_and_utf8_bom_precedence_are_preserved() {
        let mut windows_1252 = b"<meta charset=windows-1252>caf".to_vec();
        windows_1252.push(0xe9);
        assert_eq!(
            decode_html(&windows_1252, None),
            "<meta charset=windows-1252>café"
        );

        let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
        utf8_bom.extend_from_slice("café".as_bytes());
        assert_eq!(
            decode_html(&utf8_bom, Some("text/html; charset=windows-1252")),
            "café"
        );
    }

    #[test]
    fn transport_charset_overrides_meta_and_accepts_quoted_labels() {
        let bytes = b"<meta charset='utf-8'>\x80";
        assert_eq!(
            decode_html(bytes, Some("text/html; charset=\"ISO-8859-1\"")),
            "<meta charset='utf-8'>€"
        );
    }

    #[test]
    fn meta_charset_supports_legacy_encodings_and_case_insensitive_attributes() {
        let bytes = b"<META CHARSET=windows-1252>\x80";
        assert_eq!(decode_html(bytes, None), "<META CHARSET=windows-1252>€");
    }

    #[test]
    fn meta_http_equiv_content_type_is_supported() {
        let bytes =
            b"<meta http-equiv='Content-Type' content='text/html; charset=windows-1252'>\x80";
        assert_eq!(
            decode_html(bytes, None),
            "<meta http-equiv='Content-Type' content='text/html; charset=windows-1252'>€"
        );
    }

    #[test]
    fn meta_utf16_labels_are_treated_as_utf8() {
        let bytes = b"<meta charset=utf-16>caf\xc3\xa9";
        assert_eq!(decode_html(bytes, None), "<meta charset=utf-16>café");
    }

    #[test]
    fn meta_prescan_ignores_comments_and_raw_text_contents() {
        let bytes = b"<!-- <meta charset=windows-1252> --><script>const x='<meta charset=shift_jis>';</script><meta charset=utf-8>\xc3\xa9";
        assert_eq!(
            decode_html(bytes, None),
            String::from_utf8(bytes.to_vec()).unwrap()
        );
    }

    #[test]
    fn meta_charset_is_only_scanned_in_the_first_1024_bytes() {
        let mut bytes = vec![b' '; 1024];
        bytes.extend_from_slice(b"<meta charset=windows-1252>\x80");
        assert!(decode_html(&bytes, None).contains('\u{fffd}'));
    }

    #[test]
    fn plain_text_uses_transport_encoding_but_does_not_scan_meta_markup() {
        assert_eq!(
            decode_plain_text(b"\x80", Some("text/plain; charset=windows-1252")),
            "€"
        );
        assert_eq!(
            decode_plain_text(b"<meta charset=windows-1252>\x80", None),
            "<meta charset=windows-1252>\u{fffd}"
        );
    }

    #[test]
    fn stylesheet_at_charset_is_used_only_when_no_protocol_charset_exists() {
        let bytes = b"@charset \"windows-1252\";.x::after{content:'\x80'}";
        assert_eq!(
            decode_stylesheet(bytes, None),
            "@charset \"windows-1252\";.x::after{content:'€'}"
        );
        assert_eq!(
            decode_stylesheet(bytes, Some("text/css; charset=utf-8")),
            "@charset \"windows-1252\";.x::after{content:'\u{fffd}'}"
        );
    }

    #[test]
    fn stylesheet_bom_wins_and_charset_rule_must_start_at_the_beginning() {
        let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
        utf8_bom.extend_from_slice(b"@charset \"windows-1252\";\xc3\xa9");
        assert_eq!(
            decode_stylesheet(&utf8_bom, Some("text/css; charset=windows-1252")),
            "@charset \"windows-1252\";é"
        );

        assert!(decode_stylesheet(b" @charset \"windows-1252\";\x80", None).contains('\u{fffd}'));
        assert!(decode_stylesheet(b"@charset 'windows-1252';\x80", None).contains('\u{fffd}'));
    }
}
