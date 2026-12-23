use std::time::Duration;

use cctv_core::config::{TimestampKind, TimestampService};

use crate::roots::FREETSA_ROOT;

/// Free public services that worked and verified on 2026-12-22, none of which
/// needs an account or contract as far as their published terms say. Left out
/// although they answer: GlobalSign and Certum (terms: customers, or free only
/// for private persons and non-profits), IdenTrust (agreement requires one of
/// their code signing certificates), Entrust (served by Sectigo).
///
/// They are disabled; the administrator picks.
pub fn presets() -> Vec<TimestampService> {
    use TimestampKind::{OpenTimestamps, Rfc3161};
    [
        (
            "digicert",
            "DigiCert",
            Rfc3161,
            "http://timestamp.digicert.com",
            None,
        ),
        (
            "sectigo",
            "Sectigo",
            Rfc3161,
            "http://timestamp.sectigo.com",
            None,
        ),
        ("sslcom", "SSL.com", Rfc3161, "http://ts.ssl.com", None),
        (
            "freetsa",
            "FreeTSA",
            Rfc3161,
            "https://freetsa.org/tsr",
            Some(FREETSA_ROOT),
        ),
        (
            "ots-alice",
            "OpenTimestamps (Alice)",
            OpenTimestamps,
            "https://a.pool.opentimestamps.org",
            None,
        ),
        (
            "ots-bob",
            "OpenTimestamps (Bob)",
            OpenTimestamps,
            "https://b.pool.opentimestamps.org",
            None,
        ),
        (
            "ots-eternitywall",
            "OpenTimestamps (Eternity Wall)",
            OpenTimestamps,
            "https://a.pool.eternitywall.com",
            None,
        ),
        (
            "ots-catallaxy",
            "OpenTimestamps (Catallaxy)",
            OpenTimestamps,
            "https://ots.btc.catallaxy.com",
            None,
        ),
    ]
    .into_iter()
    .map(|(id, name, kind, url, ca)| TimestampService {
        id: id.into(),
        name: name.into(),
        kind,
        url: url.into(),
        enabled: false,
        ca_pem: ca.map(str::to_owned),
        auth: None,
    })
    .collect()
}

/// The least time between two requests to a service. The caller spaces them.
pub fn min_interval(service: &TimestampService) -> Duration {
    let host = url::Url::parse(&service.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned));
    Duration::from_secs(match host.as_deref() {
        // Sectigo asks scripts to wait 15 seconds or more between requests.
        Some("timestamp.sectigo.com" | "timestamp.entrust.net") => 15,
        // No published limit for the others; this is courtesy.
        _ => 5,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_well_formed() {
        let all = presets();
        let mut ids: Vec<_> = all.iter().map(|s| &s.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), all.len());
        for s in &all {
            crate::check_service(s).unwrap();
            assert!(!s.enabled);
        }
        let sectigo = all.iter().find(|s| s.id == "sectigo").unwrap();
        assert_eq!(min_interval(sectigo).as_secs(), 15);
    }
}
