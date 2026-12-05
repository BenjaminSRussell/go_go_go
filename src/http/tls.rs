//! TLS fingerprint profile names. The Go original selected a profile name but never wired uTLS
//! into the transport (plain TLS 1.2+), so only the profile/header mapping is ported.
use super::headers::{BROWSER_PROFILES, BrowserProfile};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsProfile {
    pub name: &'static str,
}

pub const TLS_PROFILES: [TlsProfile; 5] = [
    TlsProfile { name: "Chrome_120" },
    TlsProfile { name: "Firefox_120" },
    TlsProfile { name: "Edge_106" },
    TlsProfile { name: "Chrome_131" },
    TlsProfile { name: "Chrome_133" },
];

#[derive(Debug, Default)]
pub struct TlsFingerprinter;

impl TlsFingerprinter {
    pub fn new() -> Self {
        Self
    }

    pub fn random_profile(&self) -> TlsProfile {
        TLS_PROFILES[(rand::random::<f64>() * TLS_PROFILES.len() as f64) as usize % TLS_PROFILES.len()].clone()
    }

    /// Header profile consistent with the TLS profile (indexes match the Go original verbatim).
    pub fn matching_header_profile(&self, p: &TlsProfile) -> BrowserProfile {
        match p.name {
            "Firefox_120" => BROWSER_PROFILES[2],
            "Edge_106" => BROWSER_PROFILES[1],
            _ => BROWSER_PROFILES[0],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprinter_profiles() {
        let tf = TlsFingerprinter::new();
        let p = tf.random_profile();
        assert!(!p.name.is_empty());
        assert!(tf.matching_header_profile(&TlsProfile { name: "Firefox_120" }).user_agent.contains("Firefox"));
        assert!(tf.matching_header_profile(&TlsProfile { name: "Chrome_131" }).user_agent.contains("Chrome"));
    }
}
