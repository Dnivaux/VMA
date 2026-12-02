//! Where a source is read from (ADR 0021 § 6): a file, or an http(s) address (rustls with
//! the system's certificates, 5 s at most). A Google Sheets sharing link is read as its CSV
//! export (the sheet shared for reading; no API key).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use vma_engine::DataLocation;

/// Bytes read from a source, at most.
pub const MAX_BYTES: u64 = 32 << 20;
/// Longest wait for an address.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// What reads addresses (one per thread: connections are kept).
pub fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .user_agent("VMA")
        .tls_config(tls)
        .build()
        .into()
}

/// The bytes of a source.
pub fn read(location: &DataLocation, agent: &ureq::Agent) -> Result<Vec<u8>, String> {
    match location {
        DataLocation::File(path) => read_file(path),
        DataLocation::Url(url) => {
            let url = google_sheets_csv(url).unwrap_or_else(|| url.trim().to_owned());
            let mut response = agent.get(&url).call().map_err(|e| format!("{url} : {e}"))?;
            response
                .body_mut()
                .with_config()
                .limit(MAX_BYTES)
                .read_to_vec()
                .map_err(|e| format!("{url} : {e}"))
        }
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{} : {e}", path.display()))?
        .len();
    if size > MAX_BYTES {
        return Err(format!("{} : plus de 32 Mio", path.display()));
    }
    std::fs::read(path).map_err(|e| format!("{} : {e}", path.display()))
}

/// When a file last changed (`None`: not readable).
pub fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The CSV export of a Google Sheets link (`…/spreadsheets/d/<id>/edit#gid=<n>` →
/// `…/spreadsheets/d/<id>/export?format=csv&gid=<n>`); `None` for any other address, or
/// one already exporting.
pub fn google_sheets_csv(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://docs.google.com/spreadsheets/d/")
        .or_else(|| url.strip_prefix("http://docs.google.com/spreadsheets/d/"))?;
    let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
    if id.is_empty() || id == "e" || tail.starts_with("export") || tail.starts_with("pub") {
        return None;
    }
    let gid = tail
        .split(['#', '?', '&'])
        .find_map(|part| part.strip_prefix("gid="))
        .filter(|g| g.chars().all(|c| c.is_ascii_digit()) && !g.is_empty());
    Some(match gid {
        Some(gid) => {
            format!("https://docs.google.com/spreadsheets/d/{id}/export?format=csv&gid={gid}")
        }
        None => format!("https://docs.google.com/spreadsheets/d/{id}/export?format=csv"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_sheets_links_are_read_as_csv() {
        assert_eq!(
            google_sheets_csv("https://docs.google.com/spreadsheets/d/1AbC_d-9/edit#gid=42")
                .as_deref(),
            Some("https://docs.google.com/spreadsheets/d/1AbC_d-9/export?format=csv&gid=42")
        );
        assert_eq!(
            google_sheets_csv("https://docs.google.com/spreadsheets/d/1AbC/edit?usp=sharing")
                .as_deref(),
            Some("https://docs.google.com/spreadsheets/d/1AbC/export?format=csv")
        );
        assert_eq!(
            google_sheets_csv("https://docs.google.com/spreadsheets/d/1AbC/export?format=csv"),
            None
        );
        assert_eq!(google_sheets_csv("https://exemple.fr/data.csv"), None);
    }
}
