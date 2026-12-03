use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn property_criterion_evidence_and_waiver_scope(
        waived in any::<bool>(),
        own in any::<bool>(),
        approved in any::<bool>(),
        supplied in any::<bool>(),
    ) {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::new(home.path());
        let doc = service
            .create_user(
                "a",
                "create",
                parse(json!({"title":"T","goal":"G","doneMeans":[{"id":"c","text":"Check"}]}))
                    .unwrap(),
            )
            .unwrap()
            .receipt;
        let id = doc["matterId"].as_str().unwrap();
        let criterion = json!({"id":"c","text":"Check"});
        let receipt = json!({"answerReceiptId":"r","answerOptionId":if approved {"approve"} else {"reject"},"targetBriefRevision":doc["briefRevision"],"approveDoneMeans":[{"id":"c","text":"Check","status":"waived"}]});
        service
            .store
            .write("a", |tx| {
                tx.activity(
                    id,
                    &mut peer_store::matter::Activity {
                        activity_id: "decision".into(),
                        seq: 0,
                        kind: "decision_answered".into(),
                        actor_kind: "user".into(),
                        body: "answer".into(),
                        payload: receipt,
                        operation_id: "op".into(),
                        created_at: "2026-12-04T00:00:00Z".into(),
                    },
                )
            })
            .unwrap();
        let facts = CandidateFacts {
            version: json!("v1"),
            plan: None,
            run: Value::Null,
            rows: if own {
                vec![json!({"evidenceRef":"e"})]
            } else {
                vec![]
            },
        };
        let check:MatterCriterionReview=parse(json!({"criterionId":"c","status":if waived {"waived"} else {"met"},"summary":"review","evidenceRefs":if !waived && supplied {vec!["e"]} else {vec![]},"waiverReceiptRef":(waived && supplied).then_some("r")})).unwrap();
        let ok = service
            .store
            .read(
                if own { "a" } else { "b" },
                |r| -> peer_store::matter::MatterStoreResult<bool> {
                    Ok(facts
                        .check_criterion(r.unwrap(), &doc, &criterion, &check)
                        .is_ok())
                },
            )
            .unwrap();
        prop_assert_eq!(ok, supplied && own && (!waived || approved));
    }
}
