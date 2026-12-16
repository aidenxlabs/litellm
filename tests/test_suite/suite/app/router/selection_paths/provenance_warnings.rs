//! The warning a rejected wrapped value leaves (design §8.15): it names the fixed code of each
//! rejection, whatever the client put in the value.

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use litellm_app::router::provenance::{Unwrapped, unwrap};
use litellm_domain::ids::TeamId;
use litellm_ports::continuity::{ProvenanceSealer, SealError};
use ulid::Ulid;
use zeroize::Zeroizing;

use crate::support::capture_logs;

/// A sealer whose `open` answers `plain` (`None`: the value does not authenticate).
struct Opens(Option<Vec<u8>>);

impl ProvenanceSealer for Opens {
    fn seal(&self, _team: TeamId, _plain: &[u8]) -> Result<Vec<u8>, SealError> {
        Err(SealError::Invalid)
    }

    fn open(&self, _team: TeamId, _sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, SealError> {
        self.0.clone().map(Zeroizing::new).ok_or(SealError::Invalid)
    }
}

/// Unwraps `wrapped` until its warning is written: the warnings of one code are limited per
/// second process-wide, so another test may have spent this second's.
fn warned_code(sealer: &Opens, wrapped: &str, code: &str) {
    let (logs, _guard) = capture_logs();
    let team = TeamId::new(Ulid::new());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            matches!(
                unwrap(sealer, team, wrapped),
                Unwrapped::NoProvenance { opaque_or_raw } if opaque_or_raw == wrapped
            ),
            "{wrapped} carries no provenance"
        );
        let text = logs.text();
        if text.contains(code) {
            assert!(text.contains("continuity_provenance_invalid"), "{text}");
            return;
        }
        assert!(Instant::now() < deadline, "no {code} warning: {text}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn each_rejection_of_a_wrapped_value_is_warned_with_its_fixed_code() {
    let sealed = format!("lcp1:{}:opaque", URL_SAFE_NO_PAD.encode([1u8, 2, 3]));

    warned_code(&Opens(None), "lcp1:no-separator", "missing_separator");
    warned_code(&Opens(None), "lcp1:not*base64:opaque", "encoding");
    warned_code(&Opens(None), &sealed, "auth_failed");
    warned_code(&Opens(Some(vec![0xff, 0x00])), &sealed, "malformed");
}
