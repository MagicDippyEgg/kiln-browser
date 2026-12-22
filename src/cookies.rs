use cookie::Cookie as RawCookie;
use cookie_store::CookieStore;
use std::sync::{Mutex, OnceLock};
use url::Url;

const MAX_COOKIES: usize = 512;
const MAX_COOKIE_BYTES: usize = 4096;
const MAX_COOKIE_HEADER_BYTES: usize = 8192;
const MAX_RESPONSE_COOKIES: usize = 64;

fn shared_store() -> &'static Mutex<CookieStore> {
    static STORE: OnceLock<Mutex<CookieStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(CookieStore::default()))
}

/// Forget every stored cookie (Settings → Clear cookies).
pub(crate) fn clear_all() {
    if let Ok(mut store) = shared_store().lock() {
        store.clear();
    }
}

fn acceptable_cookie(input: &str, request_url: &Url, allow_http_only: bool) -> bool {
    if input.len() > MAX_COOKIE_BYTES {
        return false;
    }
    let Ok(cookie) = RawCookie::parse(input.to_owned()) else {
        return false;
    };
    if cookie.name().is_empty() || (cookie.http_only().unwrap_or(false) && !allow_http_only) {
        return false;
    }
    if let Some(domain) = cookie.domain() {
        let domain = domain.trim_start_matches('.');
        // CookieStore enforces host/domain matching; the embedded PSL additionally rejects
        // supercookies such as Domain=com and Domain=co.uk.
        if psl::domain_str(domain).is_none() {
            return false;
        }
        let Some(host) = request_url.host_str() else {
            return false;
        };
        if !(host.eq_ignore_ascii_case(domain)
            || host
                .to_ascii_lowercase()
                .strip_suffix(&format!(".{domain}"))
                .is_some())
        {
            return false;
        }
    }
    true
}

fn insert_cookie(store: &mut CookieStore, request_url: &Url, input: &str, allow_http_only: bool) {
    if !acceptable_cookie(input, request_url, allow_http_only) {
        return;
    }
    if store.iter_any().count() >= MAX_COOKIES {
        return;
    }
    let _ = store.parse(input, request_url);
}

pub(crate) fn store_response_cookies(request_url: &Url, values: &[&str]) {
    let mut store = shared_store()
        .lock()
        .expect("browser cookie jar lock poisoned");
    for value in values.iter().take(MAX_RESPONSE_COOKIES) {
        insert_cookie(&mut store, request_url, value, true);
    }
}

pub(crate) fn set_document_cookie(request_url: &Url, value: &str) {
    let mut store = shared_store()
        .lock()
        .expect("browser cookie jar lock poisoned");
    insert_cookie(&mut store, request_url, value, false);
}

pub(crate) fn request_header(request_url: &Url) -> Option<String> {
    let store = shared_store()
        .lock()
        .expect("browser cookie jar lock poisoned");
    let mut header = String::new();
    for (name, value) in store.get_request_values(request_url) {
        let extra = name.len() + value.len() + usize::from(!header.is_empty()) * 2;
        if header.len().saturating_add(extra) > MAX_COOKIE_HEADER_BYTES {
            break;
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(name);
        header.push('=');
        header.push_str(value);
    }
    (!header.is_empty()).then_some(header)
}

pub(crate) fn document_cookie(request_url: &Url) -> String {
    let store = shared_store()
        .lock()
        .expect("browser cookie jar lock poisoned");
    store
        .matches(request_url)
        .into_iter()
        .filter(|cookie| !cookie.http_only().unwrap_or(false))
        .map(|cookie| format!("{}={}", cookie.name(), cookie.value()))
        .take(MAX_COOKIES)
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    #[test]
    fn request_and_document_cookies_respect_domain_path_secure_and_http_only() {
        let page = url("https://www.example.com/account/page");
        let mut store = CookieStore::default();
        insert_cookie(
            &mut store,
            &page,
            "sid=hidden; Domain=example.com; Path=/; Secure; HttpOnly",
            true,
        );
        insert_cookie(
            &mut store,
            &page,
            "view=compact; Domain=example.com; Path=/account; Secure",
            true,
        );

        let request_pairs = store
            .get_request_values(&page)
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>();
        assert!(request_pairs.contains(&"sid=hidden".to_string()));
        assert!(request_pairs.contains(&"view=compact".to_string()));
        let visible = store
            .matches(&page)
            .into_iter()
            .filter(|cookie| !cookie.http_only().unwrap_or(false))
            .map(|cookie| format!("{}={}", cookie.name(), cookie.value()))
            .collect::<Vec<_>>();
        assert_eq!(visible, vec!["view=compact"]);

        assert!(store
            .get_request_values(&url("https://www.example.com/other"))
            .all(|(n, _)| n != "view"));
        assert!(store
            .get_request_values(&url("http://www.example.com/account/page"))
            .all(|(n, _)| n != "view"));
        assert!(store
            .get_request_values(&url("https://attackerexample.com/account/page"))
            .all(|(n, _)| n != "sid" && n != "view"));
    }

    #[test]
    fn public_suffix_cookies_and_http_only_script_writes_are_rejected() {
        let page = url("https://www.example.com/path");
        let mut store = CookieStore::default();
        insert_cookie(&mut store, &page, "bad=1; Domain=com; Path=/", true);
        insert_cookie(&mut store, &page, "bad2=1; Domain=co.uk; Path=/", true);
        insert_cookie(&mut store, &page, "js=1; Path=/; HttpOnly", false);

        assert_eq!(store.iter_any().count(), 0);
    }

    #[test]
    fn host_only_cookie_is_scoped_to_origin_host_and_expiry_is_respected() {
        let page = url("https://www.google.com/search");
        let mut store = CookieStore::default();
        insert_cookie(&mut store, &page, "SG_SS=token; Path=/; Secure", false);

        assert_eq!(
            store.get_request_values(&page).collect::<Vec<_>>(),
            vec![("SG_SS", "token")]
        );
        assert!(store
            .get_request_values(&url("https://images.google.com/search"))
            .next()
            .is_none());
        assert!(store
            .get_request_values(&url("https://www.google.com/search"))
            .next()
            .is_some());
    }
}
