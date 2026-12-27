//! Pure share-link parser and formatter for project packs.
//!
//! Supported forms (shared between CLI, desktop, and P4 web app):
//! - Local filesystem path (e.g. `./blink.slabvolt`, `/tmp/project.zip`)
//! - `file://` URL pointing to a local path (empty host or `localhost`)
//! - `https://` URL pointing directly to a `.slabvolt` / `.zip` archive
//! - Web app wrapper URL carrying a `pack=<percent-encoded-https-url>` query parameter
//!   (for example `https://slabvolt.com/?pack=https%3A%2F%2Fexample.com%2Fblink.slabvolt`)

use std::fmt;

/// Error returned when parsing or formatting a [`ShareLink`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareLinkError {
    /// The input string is empty, uses an unsupported scheme, or is malformed.
    Invalid(String),
}

impl fmt::Display for ShareLinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(msg) => write!(f, "invalid share link: {msg}"),
        }
    }
}

impl std::error::Error for ShareLinkError {}

/// A parsed reference to a Slabvolt project pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareLink {
    /// A local filesystem path (archive file or unpacked project directory).
    Path(String),
    /// A decoded local path from a `file://` URL.
    FileUrl(String),
    /// An `https://` URL pointing to a hosted project pack archive.
    HttpsUrl(String),
}

impl ShareLink {
    /// Parse a local path, `file://` URL, `https://` pack URL, or web app `?pack=` URL.
    ///
    /// # Errors
    ///
    /// Returns [`ShareLinkError::Invalid`] if the input is blank, uses an insecure or
    /// disallowed scheme (`http://`, `ftp://`, `javascript:`, `data:`), includes URL
    /// credentials (`user:pass@host`), or uses a non-local `file://` host.
    pub fn parse(input: &str) -> Result<Self, ShareLinkError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(ShareLinkError::Invalid("share link must not be empty".to_owned()));
        }

        if let Some(rest) = strip_ascii_prefix(trimmed, "https://") {
            let url = validate_https_url(trimmed, rest)?;
            if let Some(inner) = extract_pack_query_param(&url)? {
                let inner_rest = strip_ascii_prefix(&inner, "https://").ok_or_else(|| {
                    ShareLinkError::Invalid("web share link 'pack' parameter must be an https:// URL".to_owned())
                })?;
                let inner_url = validate_https_url(&inner, inner_rest)?;
                return Ok(Self::HttpsUrl(inner_url));
            }
            return Ok(Self::HttpsUrl(url));
        }

        if let Some(rest) = strip_ascii_prefix(trimmed, "file://") {
            let path = parse_file_url(rest)?;
            return Ok(Self::FileUrl(path));
        }

        // Reject any other explicit URI scheme (http:, ftp:, javascript:, data:, etc.),
        // while still allowing Windows drive paths like C:\foo\bar.slabvolt.
        if let Some(scheme) = explicit_uri_scheme(trimmed) {
            return Err(ShareLinkError::Invalid(format!(
                "unsupported scheme '{scheme}:'; use a local path, file://, or https://"
            )));
        }

        Ok(Self::Path(trimmed.to_owned()))
    }

    /// Return `true` if opening this link requires fetching bytes over the network.
    #[must_use]
    pub fn requires_network(&self) -> bool {
        matches!(self, Self::HttpsUrl(_))
    }

    /// Return the local filesystem path for [`ShareLink::Path`] and [`ShareLink::FileUrl`].
    #[must_use]
    pub fn local_path(&self) -> Option<String> {
        match self {
            Self::Path(p) | Self::FileUrl(p) => Some(p.clone()),
            Self::HttpsUrl(_) => None,
        }
    }

    /// Format an absolute local filesystem path as a `file://` URL.
    ///
    /// Unix paths give `file:///home/user/demo.slabvolt`. Windows drive paths such as
    /// `C:\Users\demo.slabvolt` give `file:///C:/Users/demo.slabvolt`: backslashes
    /// become forward slashes and the drive letter follows the empty host's slash.
    /// Characters outside the URL unreserved set are percent-encoded.
    ///
    /// # Errors
    ///
    /// Returns [`ShareLinkError::Invalid`] if `path` is empty or not absolute (a
    /// `file://` URL always names an absolute path).
    pub fn format_file_url(path: &str) -> Result<String, ShareLinkError> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(ShareLinkError::Invalid("local path must not be empty".to_owned()));
        }
        let slashed = trimmed.replace('\\', "/");
        let url_path = if slashed.starts_with('/') {
            slashed
        } else if is_windows_drive_path(&slashed) {
            format!("/{slashed}")
        } else {
            return Err(ShareLinkError::Invalid(format!(
                "'{trimmed}' is not an absolute path; file:// URLs need an absolute path"
            )));
        };
        Ok(format!("file://{}", percent_encode_path(&url_path)))
    }

    /// Format an [`ShareLink::HttpsUrl`] as a P4 web app share link:
    /// `<app_base>?pack=<percent-encoded-https-url>`.
    ///
    /// # Errors
    ///
    /// Returns [`ShareLinkError::Invalid`] if this link is not an `https://` URL or if
    /// `app_base` is not a valid `https://` URL.
    pub fn format_web_url(&self, app_base: &str) -> Result<String, ShareLinkError> {
        let Self::HttpsUrl(pack_url) = self else {
            return Err(ShareLinkError::Invalid(
                "only https:// pack URLs can be formatted as web share links".to_owned(),
            ));
        };
        let base_trimmed = app_base.trim();
        let base_rest = strip_ascii_prefix(base_trimmed, "https://")
            .ok_or_else(|| ShareLinkError::Invalid("web app base URL must start with https://".to_owned()))?;
        let base = validate_https_url(base_trimmed, base_rest)?;
        let sep = if base.contains('?') { '&' } else { '?' };
        let encoded = percent_encode(pack_url);
        Ok(format!("{base}{sep}pack={encoded}"))
    }
}

fn strip_ascii_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn explicit_uri_scheme(s: &str) -> Option<&str> {
    let colon = s.find(':')?;
    if colon <= 1 {
        // Single-letter prefix like "C:\..." is a Windows drive path, not a URI scheme.
        return None;
    }
    let scheme = &s[..colon];
    if scheme
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        && scheme.as_bytes()[0].is_ascii_alphabetic()
    {
        Some(scheme)
    } else {
        None
    }
}

fn validate_https_url(full: &str, after_scheme: &str) -> Result<String, ShareLinkError> {
    if after_scheme.is_empty() {
        return Err(ShareLinkError::Invalid("https:// URL has no host".to_owned()));
    }
    if full.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(ShareLinkError::Invalid(
            "https:// URL contains whitespace or control characters".to_owned(),
        ));
    }
    let authority_end = after_scheme.find(['/', '?', '#']).unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() {
        return Err(ShareLinkError::Invalid("https:// URL has no host".to_owned()));
    }
    if authority.contains('@') {
        return Err(ShareLinkError::Invalid(
            "credentials in share link URLs are not allowed".to_owned(),
        ));
    }
    Ok(full.to_owned())
}

/// `true` for `C:/...`, `C:\...` or the legacy `C|/...` drive form.
fn is_windows_drive_path(path: &str) -> bool {
    let b = path.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && matches!(b[1], b':' | b'|');
    drive && (b.len() == 2 || matches!(b[2], b'/' | b'\\'))
}

fn parse_file_url(after_scheme: &str) -> Result<String, ShareLinkError> {
    // Accepted forms, all naming a path on this machine:
    // - `file:///path` (empty host)
    // - `file://localhost/path`
    // - `file://C:/path` or `file://C:\path`: a Windows drive path written without the
    //   empty host's slash. `C:` is a drive, not a remote host.
    let raw_path = if let Some(rest) = after_scheme.strip_prefix('/') {
        format!("/{rest}")
    } else if let Some(rest) = strip_ascii_prefix(after_scheme, "localhost/") {
        format!("/{rest}")
    } else if is_windows_drive_path(after_scheme) {
        format!("/{after_scheme}")
    } else {
        return Err(ShareLinkError::Invalid(
            "file:// URL must omit the host (file:///...) or use localhost".to_owned(),
        ));
    };
    let decoded = percent_decode(&raw_path)?;
    let path = normalize_file_url_path(&decoded);
    if path.is_empty() {
        return Err(ShareLinkError::Invalid("file:// URL path is empty".to_owned()));
    }
    Ok(path)
}

/// Turn a decoded `file://` URL path into a filesystem path.
///
/// `/C:/dir/demo.slabvolt` names the Windows path `C:/dir/demo.slabvolt`, so the slash
/// in front of the drive letter is dropped on every platform. Backslashes in a drive
/// path become forward slashes, and the legacy `C|` drive form becomes `C:`.
fn normalize_file_url_path(decoded: &str) -> String {
    if let Some(drive) = decoded.strip_prefix('/')
        && is_windows_drive_path(drive)
    {
        let mut drive = drive.replace('\\', "/");
        if drive.as_bytes()[1] == b'|' {
            drive.replace_range(1..2, ":");
        }
        return drive;
    }
    decoded.to_owned()
}

fn extract_pack_query_param(url: &str) -> Result<Option<String>, ShareLinkError> {
    let without_frag = url.split('#').next().unwrap_or(url);
    let Some((_, query)) = without_frag.split_once('?') else {
        return Ok(None);
    };
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "pack"
        {
            return percent_decode(v).map(Some);
        }
    }
    Ok(None)
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

/// Percent-encode a `file://` URL path, leaving `/` and `:` readable.
fn percent_encode_path(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/' | b':') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

fn percent_decode(input: &str) -> Result<String, ShareLinkError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(ShareLinkError::Invalid("truncated percent-encoding in URL".to_owned()));
            }
            let hi = from_hex(bytes[i + 1])?;
            let lo = from_hex(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ShareLinkError::Invalid("percent-decoded URL is not valid UTF-8".to_owned()))
}

fn from_hex(b: u8) -> Result<u8, ShareLinkError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(ShareLinkError::Invalid(
            "invalid hex digit in percent-encoding".to_owned(),
        )),
    }
}
