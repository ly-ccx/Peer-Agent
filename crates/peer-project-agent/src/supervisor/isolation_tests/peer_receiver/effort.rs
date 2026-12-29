//! Real Worker host, single-writer admission, queued turns and Chat encoder.
//! The in-memory responder observes actual request bytes with no live provider.
use super::*;
use peer_runtime::model::{
    NativeModel, ModelConfig,
    wire::{GenerationOptions, Wire},
};

#[tokio::test]
async fn worker_effort_applies_to_each_next_matter_turn_including_return_to_original() {
    exercise_native(true, Stop::Series, None, false, false, true).await;
}
#[tokio::test]
async fn worker_effort_applies_to_each_next_standalone_turn() {
    // The existing standalone::series fixture uses Repeat for a successful
    // opening plus a duplicate acknowledgement on every queued turn.
    CUT.set(Cut::Repeat);
    exercise_native(false, Stop::SoloSeries, None, false, false, true).await;
    CUT.set(Cut::None);
}
pub(super) fn setup(root: &std::path::Path) {
    std::fs::write(root.join("llm-providers.json"),json!({"version":2,
        "channels":[{"id":"openai","channelId":"openai-compatible","provider":"openai",
            "authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],
        "models":[{"id":"entry","groupId":"openai","model":"mock-e2e-model","isDefault":true,
          "supportsVision":true,"supportsReasoning":true,"enabled":true,"reasoningEffortLevels":["low","high"],
          "reasoningDefaultEffort":"low"}]}).to_string()).unwrap();
    std::fs::write(
        root.join("settings.json"),
        json!({"modelRouting":{"roles":{
        "session_worker":{"mode":"fixed","modelProviderId":"entry","reasoningEffort":"low"}}}})
        .to_string(),
    )
    .unwrap();
}
pub(super) fn model() -> NativeModel {
    NativeModel::new(
        ModelConfig {
            endpoint: "http://127.0.0.1:1".into(),
            model: "mock-e2e-model".into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions {
                supports_reasoning: true,
                effort: "low".into(),
                ..Default::default()
            },
        },
        None,
        std::time::Duration::from_secs(10),
    )
    .unwrap()
}

pub(super) fn on_start(out: &Observe<'_>) {
    let sup = out.supervisor;
    let plan = sup.read_plan(&out.plan).unwrap();
    let o = &plan["delegationOrigin"];
    let fact = sup
        .worker_effort_view(&plan)
        .unwrap()
        .expect("admitted Worker");
    let active = if out.seen == 1 { "high" } else { "low" };
    assert_eq!(fact.current_effort.as_deref(), Some(active));
    // Dispatch defaults remain immutable across queued turns, including
    // the standalone snapshot. The actual per-turn admission must change.
    assert_eq!(o["modelSelection"]["worker"]["reasoningEffort"], "low");
    assert_eq!(o["runtimeAdmission"]["identity"]["effort"], active);
    assert_eq!(fact.revision, out.seen.min(2) as u64);
    if out.seen > 1 {
        return;
    }
    let next = if out.seen == 0 { "high" } else { "low" };
    let result = sup
        .set_worker_effort(
            &peer_contract::worker_delivery::SetWorkerEffortRequest {
                workspace_id: o["workspaceId"].as_str().unwrap().to_owned(),
                session_id: o["sessionId"].as_str().unwrap().to_owned(),
                follow_up_epoch: o["followUpEpoch"].as_u64().unwrap_or_default(),
                expected_revision: fact.revision,
                expected_key: fact.key,
                effort: next.to_owned(),
            },
            |ws| out.host.holds_lease(ws),
        )
        .unwrap();
    assert_eq!(result.next_effort.as_deref(), Some(next));
    assert_eq!(
        sup.read_plan(&out.plan).unwrap()["delegationOrigin"]["runtimeAdmission"],
        o["runtimeAdmission"]
    );
}
pub(super) fn verify(requests: &[Value], matter: bool) {
    let expected = ["low", "high", "low", "low", "low"];
    assert_eq!(
        requests
            .iter()
            .map(|r| r["reasoning_effort"].as_str().unwrap())
            .collect::<Vec<_>>(),
        &expected[..if matter { 5 } else { 3 }]
    );
}
