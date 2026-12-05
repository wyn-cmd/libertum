//! Hyperlinks typed into the Link dialog, and opening them.
//!
//! Only web and mail addresses are ever handed to the system (see
//! [`libertum_model::Link::is_openable`]); a `file:` link or a custom scheme stays in the file
//! and does nothing when clicked.

use libertum_model::Link;

use crate::update::UpdateError;

/// The address to store for what the writer typed: a web or mail address, or `#name` for a
/// bookmark in this document. A bare domain such as `example.org/page` gets `https://`.
/// `None` for empty text, text with spaces in the host part, or any other scheme.
pub fn normalise(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    if let Some(name) = text.strip_prefix('#') {
        return (!name.is_empty()).then(|| text.to_owned());
    }
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("mailto:") {
        return (rest.contains('@') && !rest.contains(' ')).then(|| text.to_owned());
    }
    for scheme in ["https://", "http://"] {
        if let Some(rest) = lower.strip_prefix(scheme) {
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            return (!host.is_empty() && !host.contains(' ')).then(|| text.to_owned());
        }
    }
    // Any other scheme (`ftp:`, `file:`, `javascript:`) is refused. A bare address has no
    // colon before its first slash, apart from a port number.
    let head = text.split(['/', '?', '#']).next().unwrap_or("");
    let looks_like_scheme = head.split_once(':').is_some_and(|(scheme, after)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && !after.chars().all(|c| c.is_ascii_digit())
    });
    if looks_like_scheme {
        return None;
    }
    if text.contains('@') && !text.contains('/') && !text.contains(' ') {
        return Some(format!("mailto:{text}"));
    }
    (head.contains('.') && !head.contains(' ') && !head.starts_with('.') && !head.ends_with('.'))
        .then(|| format!("https://{text}"))
}

/// Opens a link in the system's browser or mail program. Refuses anything but `http`, `https`
/// and `mailto`.
pub fn open(link: &Link) -> Result<(), UpdateError> {
    if !link.is_openable() {
        return Err(UpdateError::BadRelease);
    }
    crate::update::launch_url(link.url.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_kept_or_completed() {
        assert_eq!(
            normalise(" https://example.org/a?b=1 ").as_deref(),
            Some("https://example.org/a?b=1")
        );
        assert_eq!(
            normalise("HTTP://Example.org").as_deref(),
            Some("HTTP://Example.org")
        );
        assert_eq!(
            normalise("example.org/page").as_deref(),
            Some("https://example.org/page")
        );
        assert_eq!(
            normalise("localhost:8080/x"),
            None,
            "no dot, so not a web address"
        );
        assert_eq!(
            normalise("example.org:8080/x").as_deref(),
            Some("https://example.org:8080/x")
        );
        assert_eq!(
            normalise("mailto:me@example.org").as_deref(),
            Some("mailto:me@example.org")
        );
        assert_eq!(
            normalise("me@example.org").as_deref(),
            Some("mailto:me@example.org")
        );
        assert_eq!(normalise("#chapter-2").as_deref(), Some("#chapter-2"));
    }

    #[test]
    fn other_schemes_and_nonsense_are_refused() {
        for bad in [
            "",
            "   ",
            "#",
            "https://",
            "https:// space.org",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ftp://example.org",
            "data:text/html,hi",
            "just words",
            "mailto:",
            "mailto:nobody",
            "a\nb.org",
            ".org",
            "example.",
        ] {
            assert_eq!(normalise(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn opening_refuses_what_is_not_web_or_mail() {
        assert!(open(&Link::new(0..1, "file:///etc/passwd")).is_err());
        assert!(open(&Link::new(0..1, "#bookmark")).is_err());
    }
}
