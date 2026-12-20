use peer_protocol::memory::*;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Golden {
    scopes: Vec<MemoryScopeKey>,
    kinds: Vec<MemoryKind>,
    trust_levels: Vec<MemoryTrust>,
    statuses: Vec<MemoryStatus>,
    source_kinds: Vec<MemorySourceKind>,
    error_codes: Vec<MemoryErrorCode>,
    reference: MemoryRef,
    provenance: MemoryProvenance,
    receipt: MemoryMutationReceipt,
    new_file_receipt: MemoryMutationReceipt,
    health: MemoryHealth,
}

#[test]
fn rust_round_trips_the_shared_typescript_wire_fixture() {
    let json = include_str!("../../../packages/protocol/test-fixtures/adr140-memory-wire.json");
    let golden: Golden = serde_json::from_str(json).unwrap();
    assert_eq!(
        golden.reference.revision,
        MemoryRevision::from_bytes(b"abc")
    );
    assert!(golden.provenance.is_untrusted());
    assert_eq!(
        serde_json::to_value(golden).unwrap(),
        serde_json::from_str::<serde_json::Value>(json).unwrap()
    );
}

#[test]
fn invalid_wire_identities_fail_closed() {
    for scope in [
        "global\n",
        "Global",
        "project:",
        "project:../other",
        "project:other\n",
        "project:C:relative",
        "project:C:\\absolute",
        "project:alpha.",
        "project:alpha/beta",
        "project:CON",
        "project:lPt6.md",
        "project:Ａ",
    ] {
        assert!(
            MemoryScopeKey::try_from(scope.to_owned()).is_err(),
            "{scope:?}"
        );
    }
    for revision in [
        "A".repeat(64),
        "a".repeat(63),
        format!("{}\n", "1".repeat(64)),
    ] {
        assert!(MemoryRevision::try_from(revision).is_err());
    }
    let bad_ref = serde_json::json!({
        "scopeKey": "global", "id": "../bad", "revision": "0".repeat(64)
    });
    assert!(serde_json::from_value::<MemoryRef>(bad_ref).is_err());
}

#[test]
fn derived_provenance_retains_all_input_taints_sources_and_refs() {
    let init = MemoryProvenance::default();
    assert!(init.is_untrusted());
    let reference = MemoryRef {
        scope_key: MemoryScopeKey::project("sample").unwrap(),
        id: "topic".into(),
        revision: MemoryRevision::from_bytes(b"body"),
    };
    let external = MemoryProvenance {
        source_kind: MemorySourceKind::Web,
        sources: ["external:1".into()].into(),
        taint_set: [MemorySourceKind::Attachment].into(),
        refs: [reference.clone()].into(),
    };
    let recast = MemoryProvenance::derived(
        MemorySourceKind::UserMessageSpan,
        &[init, external.clone(), external],
    );
    assert!(recast.is_untrusted());
    assert_eq!(
        recast.taint_set,
        [
            MemorySourceKind::Unknown,
            MemorySourceKind::Web,
            MemorySourceKind::Attachment
        ]
        .into()
    );
    assert_eq!(recast.sources, ["external:1".into()].into());
    assert_eq!(recast.refs, [reference].into());
}
