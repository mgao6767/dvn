//! Bundles that lie at a web address, such as a file in a replication archive.
//!
//! Only this reads from a network, and it only ever reads: one GET for one file. What comes
//! is checked like a bundle from anywhere else, chunk by chunk against the IDs.
use dvn_core::{Error, Result};
use std::{io::Read, time::Duration};

/// Whether this names a web address and no file.
pub fn is_address(source: &str) -> bool {
    let lower = source.get(..8).unwrap_or(source).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}
/// The address without what follows `?` or `#`, which may be a secret and says nothing.
fn shown(address: &str) -> &str {
    let end = address.find(['?', '#']).unwrap_or(address.len());
    &address[..end]
}
/// The name of the file at an address, for messages.
pub fn name(address: &str) -> String {
    let path = shown(address).trim_end_matches('/');
    let after = path.split_once("://").map_or(path, |(_, rest)| rest);
    let last = after.rsplit('/').next().unwrap_or(after);
    let plain: String = last
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
        .collect();
    match plain.is_empty() {
        true => "the bundle".into(),
        false => plain,
    }
}
fn failed(address: &str, why: impl std::fmt::Display) -> Error {
    let address = shown(address);
    Error::outside(format!("{address} could not be read: {why}"))
        .named("download-failed")
        .about(address)
}
/// Ask for the file at an address and give what it holds as it arrives.
pub fn open(address: &str) -> Result<impl Read + use<>> {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .user_agent(concat!("dvn/", env!("CARGO_PKG_VERSION")))
        .build();
    let agent: ureq::Agent = config.into();
    let answer = agent.get(address).call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => failed(address, "there is no such file (404)"),
        ureq::Error::StatusCode(code @ (401 | 403)) => {
            failed(address, format!("it is not open to everybody ({code})"))
        }
        ureq::Error::StatusCode(code) => failed(address, format!("the server answered {code}")),
        e => failed(address, e),
    })?;
    Ok(answer.into_body().into_reader())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses_are_told_from_files_and_named() {
        assert!(is_address("https://example.org/a.dvnb"));
        assert!(is_address("HTTP://example.org/a.dvnb"));
        for file in [
            "a.dvnb",
            "http",
            "https:/a",
            "C:\\data\\a.dvnb",
            "ftp://x/a",
            "",
        ] {
            assert!(!is_address(file), "{file}");
        }
        let cases = [
            ("https://example.org/files/data.dvnb", "data.dvnb"),
            (
                "https://example.org/files/data.dvnb?token=secret#top",
                "data.dvnb",
            ),
            ("https://example.org/record/12/", "12"),
            ("https://example.org", "example.org"),
            ("https://example.org/%20/", "20"),
            ("https://example.org/?x", "example.org"),
        ];
        for (address, wanted) in cases {
            assert_eq!(name(address), wanted, "{address}");
        }
        let error = failed("https://example.org/a?key=secret", "no");
        assert!(!error.message.contains("secret"), "{}", error.message);
    }
}
