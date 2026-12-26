use peer_protocol::projection::*;
use serde_json::{Value, json};
fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../packages/protocol/fixtures/projection.json"
    ))
    .unwrap()
}
fn roundtrip<T: serde::de::DeserializeOwned + serde::Serialize>(v: &Value) {
    let value = serde_json::from_value::<T>(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(value).unwrap(), *v);
    if v.is_object() {
        let mut bad = v.clone();
        bad["extra"] = json!(1);
        assert!(serde_json::from_value::<T>(bad).is_err());
    }
}
#[test]
fn shared_projection_fixture() {
    let f = fixture();
    roundtrip::<ReadProjectionV1Request>(&f["request"]);
    roundtrip::<ReadProjectionV1Response>(&f["response"]);
    for v in f["enums"]["DeliveryContract"].as_array().unwrap() {
        roundtrip::<DeliveryContract>(v)
    }
    assert!(serde_json::from_value::<DeliveryContract>(json!("invalid")).is_err());
    for v in f["enums"]["FailureStage"].as_array().unwrap() {
        roundtrip::<FailureStage>(v)
    }
    assert!(serde_json::from_value::<FailureStage>(json!("invalid")).is_err());
    for v in f["enums"]["CauseCode"].as_array().unwrap() {
        roundtrip::<CauseCode>(v)
    }
    assert!(serde_json::from_value::<CauseCode>(json!("invalid")).is_err());
    for v in f["enums"]["HelperLookupSource"].as_array().unwrap() {
        roundtrip::<HelperLookupSource>(v)
    }
    assert!(serde_json::from_value::<HelperLookupSource>(json!("invalid")).is_err());
    for v in f["enums"]["HelperExitKind"].as_array().unwrap() {
        roundtrip::<HelperExitKind>(v)
    }
    assert!(serde_json::from_value::<HelperExitKind>(json!("invalid")).is_err());
    for v in f["enums"]["ProjectionOutcome"].as_array().unwrap() {
        roundtrip::<ProjectionOutcome>(v)
    }
    assert!(serde_json::from_value::<ProjectionOutcome>(json!("invalid")).is_err());
    for v in f["enums"]["ProjectionStatus"].as_array().unwrap() {
        roundtrip::<ProjectionStatus>(v)
    }
    assert!(serde_json::from_value::<ProjectionStatus>(json!("invalid")).is_err());
    for v in f["enums"]["ProjectionValidity"].as_array().unwrap() {
        roundtrip::<ProjectionValidity>(v)
    }
    assert!(serde_json::from_value::<ProjectionValidity>(json!("invalid")).is_err());
    for v in f["enums"]["GateState"].as_array().unwrap() {
        roundtrip::<GateState>(v)
    }
    assert!(serde_json::from_value::<GateState>(json!("invalid")).is_err());
    for v in f["enums"]["ReviewState"].as_array().unwrap() {
        roundtrip::<ReviewState>(v)
    }
    assert!(serde_json::from_value::<ReviewState>(json!("invalid")).is_err());
    for v in f["enums"]["FinalizationState"].as_array().unwrap() {
        roundtrip::<FinalizationState>(v)
    }
    assert!(serde_json::from_value::<FinalizationState>(json!("invalid")).is_err());
    for v in f["enums"]["TimelineState"].as_array().unwrap() {
        roundtrip::<TimelineState>(v)
    }
    assert!(serde_json::from_value::<TimelineState>(json!("invalid")).is_err());
    for v in f["enums"]["AttemptState"].as_array().unwrap() {
        roundtrip::<AttemptState>(v)
    }
    assert!(serde_json::from_value::<AttemptState>(json!("invalid")).is_err());
    for v in f["enums"]["MatterPresentationPhase"].as_array().unwrap() {
        roundtrip::<MatterPresentationPhase>(v)
    }
    assert!(serde_json::from_value::<MatterPresentationPhase>(json!("invalid")).is_err());
    for v in f["enums"]["MatterPresentationTone"].as_array().unwrap() {
        roundtrip::<MatterPresentationTone>(v)
    }
    assert!(serde_json::from_value::<MatterPresentationTone>(json!("invalid")).is_err());
    for v in f["enums"]["AttentionFlag"].as_array().unwrap() {
        roundtrip::<AttentionFlag>(v)
    }
    assert!(serde_json::from_value::<AttentionFlag>(json!("invalid")).is_err());
    for v in f["enums"]["PresentationActionKind"].as_array().unwrap() {
        roundtrip::<PresentationActionKind>(v)
    }
    assert!(serde_json::from_value::<PresentationActionKind>(json!("invalid")).is_err());

    let v = &f["response"];
    roundtrip::<MatterProjectionV2>(&v["items"][0]);
    roundtrip::<MatterPresentationV1>(&v["items"][0]["presentation"]);
    roundtrip::<TurnAttemptProjection>(&v["attempts"][0]);
    roundtrip::<QuietRailProjection>(&v["rail"][0]);
    roundtrip::<NeedsYouActionProjection>(&v["actions"][0]);
    let failure = &v["attempts"][0]["failure"];
    roundtrip::<FailureV1>(failure);
    for k in [
        "diagnosticId",
        "providerRef",
        "userSafeMessage",
        "helperExitKind",
        "helperExists",
        "causeCode",
        "subject",
    ] {
        let mut bad = failure.clone();
        bad[k] = json!("sk-CANARY-SECRET-999");
        assert!(serde_json::from_value::<FailureV1>(bad).is_err());
        if k != "providerRef" {
            let mut bad = failure.clone();
            bad.as_object_mut().unwrap().remove(k);
            assert!(serde_json::from_value::<FailureV1>(bad).is_err());
        }
    }
    let mut bad = v.clone();
    bad["nextCursor"] = Value::Null;
    assert!(serde_json::from_value::<ReadProjectionV1Response>(bad).is_err());
}

#[test]
fn nullable_and_optional_boundaries_are_distinct() {
    let f = fixture();
    let mut request = f["request"].clone();
    request["afterSeq"] = json!(0);
    request["cursor"] = json!("c");
    roundtrip::<ReadProjectionV1Request>(&request);
    let mut r = f["response"].clone();
    r["nextCursor"] = json!("next");
    r["items"][0]["executionOutcome"] = Value::Null;
    r["items"][0]["verification"]["l2"] = json!("infra_unavailable");
    r["items"][0]["finalization"]["summary"] = json!("summary");
    r["items"][0]["finalization"]["replyRef"] = json!("reply");
    r["items"][0]["timeline"]["readAt"] = json!(9);
    r["items"][0]["timeline"]["messageId"] = json!("message");
    r["attempts"][0]["parentAttemptId"] = json!("p");
    r["attempts"][0]["supersededByAttemptId"] = json!("s");
    r["attempts"][0]["replacementState"] = json!("queued");
    r["attempts"][0]["messageId"] = json!("message");
    r["rail"][0]["foldedIntoMessageId"] = json!("message");
    r["rail"][0]["attemptId"] = json!("a");
    r["actions"][0]["blockedReason"] = json!("blocked");
    roundtrip::<ReadProjectionV1Response>(&r);
    for path in [
        "/items/0/runId",
        "/attempts/0/parentAttemptId",
        "/rail/0/attemptId",
        "/actions/0/blockedReason",
        "/nextCursor",
        "/attempts/0/failure/providerRef",
    ] {
        let mut bad = r.clone();
        *bad.pointer_mut(path).unwrap() = Value::Null;
        assert!(
            serde_json::from_value::<ReadProjectionV1Response>(bad).is_err(),
            "{path}"
        );
    }
    for path in [
        "/items/0/verification",
        "/items/0/finalization",
        "/items/0/timeline",
        "/items/0/display",
        "/attempts/0/failure/subject",
        "/actions/0/subject",
    ] {
        let mut bad = r.clone();
        bad.pointer_mut(path).unwrap()["extra"] = json!(true);
        assert!(
            serde_json::from_value::<ReadProjectionV1Response>(bad).is_err(),
            "{path}"
        );
    }
}

#[test]
fn every_safe_message_matches_the_shared_dictionary() {
    let f = fixture();
    for cause in f["enums"]["CauseCode"].as_array().unwrap() {
        let code = serde_json::from_value::<CauseCode>(cause.clone()).unwrap();
        for (i, zh) in [true, false].into_iter().enumerate() {
            let failure = FailureFacts::new(FailureStage::ModelLoad, code)
                .bind(
                    FailureSubjectV1::ResultMail {
                        result_id: "r1".into(),
                        mail_seq: 3,
                    },
                    None,
                    true,
                    zh,
                )
                .unwrap();
            let wire = json!(failure);
            assert_eq!(
                wire["userSafeMessage"],
                f["messages"][cause.as_str().unwrap()][i]
            );
            roundtrip::<FailureV1>(&wire);
        }
    }
}

#[test]
fn required_action_subjects_are_single_entry_objects_before_json_normalization() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../packages/protocol/fixtures/action-subjects.json"
    ))
    .unwrap();
    let mut response = fixture()["response"].clone();
    let action = &mut response["actions"][0];
    action.as_object_mut().unwrap().remove("subject");
    assert!(serde_json::from_value::<NeedsYouActionProjection>(action.clone()).is_err());
    action["subject"] = json!("SUBJECT_FIXTURE");
    let template = response.to_string();
    for case in cases.as_array().unwrap() {
        let subject = case["raw"].as_str().unwrap();
        let raw = template.replace("\"SUBJECT_FIXTURE\"", subject);
        assert_eq!(
            serde_json::from_str::<ReadProjectionV1Response>(&raw).is_ok(),
            case["valid"].as_bool().unwrap(),
            "{subject}"
        );
    }
}
