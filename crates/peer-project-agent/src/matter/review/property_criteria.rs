use super::*;
use proptest::prelude::*;

#[test]
fn property_criterion_evidence_and_waiver_scope() {
    // Cases only read. Seed both decisions once, then select the real receipt
    // and scope for each generated review (including shrink attempts).
    let home = tempfile::tempdir().unwrap();
    MatterService::fixture(home.path(), "b");
    let service = MatterService::fixture(home.path(), "a");
    let criterion = json!({"id":"c","text":"Check"});
    let doc = service
        .create_user(
            "a",
            "create",
            parse(json!({"title":"T","goal":"G","doneMeans":[criterion]})).unwrap(),
        )
        .unwrap()
        .receipt;
    let id = doc["matterId"].as_str().unwrap();
    service
        .store
        .write("a", |tx| {
            for (receipt, answer) in [("r1", "approve"), ("r2", "reject")] {
                tx.activity(
                    id,
                    &mut peer_store::matter::Activity {
                        activity_id: format!("decision-{answer}"),
                        seq: 0,
                        kind: "decision_answered".into(),
                        actor_kind: "user".into(),
                        body: "answer".into(),
                        payload: json!({
                            "answerReceiptId":receipt, "answerOptionId":answer,
                            "targetBriefRevision":doc["briefRevision"],
                            "approveDoneMeans":[{"id":"c","text":"Check","status":"waived"}]
                        }),
                        operation_id: format!("op-{answer}"),
                        created_at: "2026-12-04T00:00:00Z".into(),
                    },
                )?;
            }
            Ok::<_, MatterStoreError>(())
        })
        .unwrap();

    proptest!(|(waived in any::<bool>(), own in any::<bool>(), approved in any::<bool>(), supplied in any::<bool>())| {
        let facts = CandidateFacts {
            version: json!("v1"),
            plan: None,
            run: Value::Null,
            rows: if own { vec![json!({"evidenceRef":"e"})] } else { vec![] },
        };
        let receipt = if approved { "r1" } else { "r2" };
        let check: MatterCriterionReview = parse(json!({
            "criterionId":"c", "status":if waived {"waived"} else {"met"}, "summary":"review",
            "evidenceRefs":if !waived && supplied {vec!["e"]} else {vec![]},
            "waiverReceiptRef":(waived && supplied).then_some(receipt)
        })).unwrap();
        let ok = service.store.read(if own { "a" } else { "b" }, |r| {
            Ok::<_, MatterStoreError>(
                facts.check_criterion(r.unwrap(), &doc, &criterion, &check).is_ok()
            )
        }).unwrap();
        prop_assert_eq!(ok, supplied && own && (!waived || approved));
    });
}
