//! Comparison only, after the caller's own admission limits. Never use these
//! bytes for signatures, permission digests, history or wire serialization.
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy)]
pub enum JsonIdentityDomain {
    Routine,
    VaultApproval,
    VerifierObservation,
}

impl JsonIdentityDomain {
    fn name(self) -> &'static str {
        match self {
            Self::Routine => "routine",
            Self::VaultApproval => "vault-approval",
            Self::VerifierObservation => "verifier-observation",
        }
    }

    /// The caller supplies an owned comparison copy. Domain and generation
    /// are also inside the digest, so a new format cannot silently alias v1.
    pub fn fingerprint(self, mut payload: Value) -> serde_json::Result<String> {
        normalize(&mut payload);
        let bytes = serde_json::to_vec(&("peer-json", 1, self.name(), payload))?;
        Ok(format!(
            "peer-json:1:{}:{:x}",
            self.name(),
            Sha256::digest(bytes)
        ))
    }

    /// Syntax check only. Live authority and content checks belong to the owner.
    pub fn recognizes(self, stored: &str) -> bool {
        stored
            .strip_prefix("peer-json:1:")
            .and_then(|rest| rest.strip_prefix(self.name()))
            .and_then(|rest| rest.strip_prefix(':'))
            .is_some_and(is_legacy_json_fingerprint)
    }
}

/// Both original owners stored bare, lowercase SHA-256 strings.
pub fn is_legacy_json_fingerprint(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn normalize(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.sort_keys();
            fields.values_mut().for_each(normalize);
        }
        Value::Array(items) => items.iter_mut().for_each(normalize),
        Value::Number(n) if n.is_f64() && n.as_f64() == Some(0.0) => *value = Value::from(0.0),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::JsonIdentityDomain::*;
    use serde_json::json;

    #[test]
    fn semantic_identity_v1_golden() {
        let a = json!({"\u{e000}":-0.0,"𐀀":"\"\n\\","2":[i64::MIN,u64::MAX,{"é":null,"a":1.0}],"10":0.0});
        let b = json!({"10":-0.0,"2":[i64::MIN,u64::MAX,{"a":1.0,"é":null}],"𐀀":"\"\n\\","\u{e000}":0.0});
        let expected =
            "peer-json:1:routine:93053c4be52234ca41f30065e2acd3f766f8cf038399c02318a6697f19546e07";
        assert_eq!(a, b);
        assert_eq!(Routine.fingerprint(a).unwrap(), expected);
        assert_eq!(Routine.fingerprint(b.clone()).unwrap(), expected);
        assert!(Routine.recognizes(expected));
        assert!(!VaultApproval.recognizes(expected));
        assert!(!Routine.recognizes(&expected.replace(":1:", ":2:")));
        assert!(!Routine.recognizes(&expected[..expected.len() - 1]));
        assert_ne!(VaultApproval.fingerprint(b.clone()).unwrap(), expected);
        assert_ne!(VerifierObservation.fingerprint(b).unwrap(), expected);
    }

    #[test]
    fn semantic_identity_distinguishes_every_non_object_dimension() {
        let mut ids = std::collections::HashSet::new();
        for v in [
            json!(1),
            json!(1.0),
            json!(u64::MAX),
            json!(u64::MAX - 1),
            json!("1"),
            json!(null),
            json!({}),
            json!({"x":null}),
            json!({"X":null}),
            json!(""),
            json!([]),
            json!([1, 2]),
            json!([2, 1]),
            json!("é"),
            json!("e\u{301}"),
            json!("{}"),
        ] {
            assert!(ids.insert(Routine.fingerprint(v).unwrap()));
        }
        assert!(crate::decode_operation_json(br#"{"n":-9223372036854775809}"#, 1024).is_err());
        assert!(crate::decode_operation_json(br#"{"n":"\"18446744073709551616"}"#, 1024).is_ok());
        assert!(crate::decode_operation_json(b"{}", 1).is_err());
    }
}
