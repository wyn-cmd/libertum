//! Web services that draw a QR code from a plain address, for AO3 chapters.
//!
//! AO3 cannot host a picture and strips `style`, but it allows `<img src="https://...">`. A
//! service that returns a PNG from a GET address can stand in: the text of the code goes into
//! the address, and each reader's browser fetches the picture when the chapter loads.
//!
//! **Nothing here sends a request.** This only builds the address text. Libertum writes one
//! only for the service the writer chose and acknowledged in Settings (see the app's
//! `qr_service` setting); no other service's address is ever produced.

use serde::{Deserialize, Serialize};

use crate::{AO3_QUIET_ZONE, Qr, QrError};

/// Pixels the picture draws each module with. Whole pixels keep the edges sharp.
pub const SERVICE_SCALE: usize = 5;

/// The most text sent to a service. goQR says "up to 900 characters should work in general";
/// longer text falls back to the text block.
pub const SERVICE_MAX_BYTES: usize = 800;

/// A web QR service the writer can choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    /// goQR.me's API at `api.qrserver.com`.
    GoQr,
    /// QR Gen at `qrgenapp.com`.
    QrGen,
}

impl Service {
    pub const ALL: [Service; 2] = [Service::GoQr, Service::QrGen];

    pub fn label(self) -> &'static str {
        match self {
            Service::GoQr => "goQR.me",
            Service::QrGen => "QR Gen",
        }
    }

    /// The host the pictures come from, for the writer to see before they agree.
    pub fn host(self) -> &'static str {
        match self {
            Service::GoQr => "api.qrserver.com",
            Service::QrGen => "qrgenapp.com",
        }
    }

    /// The start every address for this service shares.
    pub fn base(self) -> &'static str {
        match self {
            Service::GoQr => "https://api.qrserver.com/v1/create-qr-code/?",
            Service::QrGen => "https://qrgenapp.com/api/qr?",
        }
    }

    /// The picture's width and height in pixels for `text`: the code and its quiet zone, a
    /// whole number of pixels per module.
    pub fn pixels(text: &str) -> Result<usize, QrError> {
        Ok((Qr::smallest(text)?.size() + 2 * AO3_QUIET_ZONE) * SERVICE_SCALE)
    }

    /// The address of the picture for `text`: lowest error correction (smallest code), the
    /// quiet zone AO3's text block uses, and the exact size from [`Service::pixels`]. The text
    /// is percent-encoded. `None` when the text is empty or too long for a code or a service.
    pub fn url(self, text: &str) -> Option<String> {
        if text.is_empty() || text.len() > SERVICE_MAX_BYTES {
            return None;
        }
        let px = Self::pixels(text).ok()?;
        let data = percent_encode(text);
        let quiet = AO3_QUIET_ZONE;
        Some(match self {
            Service::GoQr => format!(
                "{}data={data}&size={px}x{px}&ecc=L&margin=0&qzone={quiet}&format=png",
                self.base()
            ),
            Service::QrGen => format!(
                "{}data={data}&format=png&size={px}&ec=L&margin={quiet}",
                self.base()
            ),
        })
    }
}

/// Percent-encodes every byte but the unreserved ones (letters, digits, `-._~`).
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
