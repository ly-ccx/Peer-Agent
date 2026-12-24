use super::*;
use crate::{
    CancellationToken,
    model::{BrowserHistory, LiveHistory, ModelConfig},
};
use std::time::Duration;
const WIRES: [Wire; 4] = [Wire::Chat, Wire::Responses, Wire::Anthropic, Wire::Gemini];

fn model(wire: Wire) -> NativeModel {
    let endpoint = if wire == Wire::Responses {
        "https://api.openai.com/v1/responses"
    } else {
        "https://api.openai.com/v1/chat/completions"
    };
    NativeModel::new(
        ModelConfig {
            model: "test".into(),
            provider: "fixture".into(),
            endpoint: endpoint.into(),
            wire,
            generation: Default::default(),
        },
        None,
        Duration::from_secs(5),
    )
    .unwrap()
}

fn scope() -> PromptScope<'static> {
    PromptScope {
        workspace_id: "workspace-private",
        bot_id: "bot-private",
        policy_revision: 1,
        memory_policy_epoch: 2,
        revocation_epochs: [0, 0],
        memory_allowed: true,
        text_only_fallback: false,
    }
}

fn tools() -> Value {
    json!([{"type":"function","function":{"name":"zulu","parameters":{"type":"object","properties":{"z":{"type":"number"},"a":{"type":"string"}}}}},{"type":"function","function":{"name":"alpha","parameters":{"type":"object","properties":{}}}}])
}

async fn encode(
    model: &NativeModel,
    scope: PromptScope<'_>,
    tools: &Value,
    messages: &[Value],
    delta: &str,
) -> Value {
    let home = tempfile::tempdir().unwrap();
    let prefix = CompiledStaticPrefix::compile(scope, model.model_id(), "frozen rules", tools);
    let request = model
        .prepare_prompt_history(
            home.path(),
            "fixture",
            prefix.with_delta(delta),
            &json!({"messages":messages}),
            &LiveHistory::default(),
            &CancellationToken::new(),
            Some(BrowserHistory {
                workspace: "fixture",
                text_only: false,
            }),
        )
        .await
        .unwrap();
    let metrics = request.prefix_metrics.as_ref().unwrap();
    assert_eq!(metrics.delta_bytes, delta.len());
    assert_eq!(
        metrics.stable_digest,
        digest(prefix.stable_system_blocks.as_bytes())
    );
    assert_eq!(
        metrics.tools_digest,
        digest(request.body["tools"].to_string().as_bytes())
    );
    serde_json::from_slice(&request.bytes).unwrap()
}

fn rows(wire: Wire, body: &Value) -> &[Value] {
    match wire {
        Wire::Chat => &body["messages"].as_array().unwrap()[1..],
        Wire::Anthropic => body["messages"].as_array().unwrap(),
        Wire::Gemini => body["contents"].as_array().unwrap(),
        Wire::Responses => body["input"].as_array().unwrap(),
    }
}

fn system(wire: Wire, body: &Value) -> &Value {
    match wire {
        Wire::Chat => &body["messages"][0],
        Wire::Anthropic => &body["system"],
        Wire::Gemini => &body["systemInstruction"],
        Wire::Responses => &body["instructions"],
    }
}

fn assert_identical(a: &Value, b: &Value) {
    let (a, b) = (
        serde_json::to_vec(a).unwrap(),
        serde_json::to_vec(b).unwrap(),
    );
    assert_eq!(digest(&a), digest(&b));
    assert_eq!(a, b);
}

#[tokio::test]
async fn forty_turns_only_change_the_trailing_delta_on_every_wire() {
    let mut history:Vec<_>=(0..40).map(|n|json!({"role":if n%2==0 {"user"} else {"assistant"},"content":format!("history-{n}")})).collect();
    history.push(json!({"role":"user","content":"current input"}));
    for wire in WIRES {
        let model = model(wire);
        let mut baseline = None;
        for round in 0..40 {
            let mask = match round {
                0 => 0,
                1..=6 => 1 << (round - 1),
                _ => round | 32,
            };
            let mut defs = tools();
            if round % 2 == 1 {
                defs.as_array_mut().unwrap().reverse();
                defs[1]["function"]["parameters"] = json!({"properties":{"a":{"type":"string"},"z":{"type":"number"}},"type":"object"});
            }
            let delta = format!(
                "<state-delta>elapsed={} steps={} roster={} matter={} hint={} memory={}</state-delta>",
                if mask & 1 == 0 { 1 } else { 47 },
                if mask & 2 == 0 { 1 } else { 9 },
                mask & 4,
                mask & 8,
                mask & 16,
                mask & 32
            );
            let body = encode(&model, scope(), &defs, &history, &delta).await;
            let base = baseline.get_or_insert_with(|| body.clone());
            let messages = rows(wire, &body);
            assert_eq!(messages.len(), 41);
            for (n, row) in messages[..40].iter().enumerate() {
                assert!(row.to_string().contains(&format!("history-{n}")));
            }
            assert_identical(system(wire, base), system(wire, &body));
            assert_identical(&base["tools"], &body["tools"]);
            assert_identical(&json!(&rows(wire, base)[..40]), &json!(&messages[..40]));
            assert_eq!(base["prompt_cache_key"], body["prompt_cache_key"]);
            assert_eq!(messages[40]["role"], "user");
            assert!(messages[40].to_string().contains(&delta));
            assert_eq!(body.to_string().matches("<state-delta>").count(), 1);
            if wire == Wire::Anthropic {
                assert_eq!(body["system"].as_array().unwrap().len(), 1);
                assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
                assert_eq!(
                    messages[39]["content"][0]["cache_control"]["type"],
                    "ephemeral"
                );
                assert_eq!(body.to_string().matches("cache_control").count(), 2);
            }
            if wire == Wire::Gemini {
                assert!(body.get("cachedContent").is_none());
            }
        }
    }
}

#[tokio::test]
async fn consecutive_parallel_calls_keep_results_together_before_delta() {
    let mut history = vec![json!({"role":"user","content":"start"})];
    for n in 0..2 {
        let (a, z) = (format!("a{n}"), format!("z{n}"));
        history.extend([
            json!({"role":"assistant","content":null,"toolCalls":[{"id":a,"name":"alpha","arguments":"{}"},{"id":z,"name":"zulu","arguments":"{}"}]}),
            json!({"role":"tool","name":"alpha","toolCallId":a,"content":"first"}),
            json!({"role":"tool","name":"zulu","toolCallId":z,"content":"second"})
        ]);
    }
    for wire in WIRES {
        let model = model(wire);
        let first = "<state-delta>1s 1 step</state-delta>";
        let next = "<state-delta>47s 9 steps hint</state-delta>";
        let a = encode(&model, scope(), &tools(), &history, first).await;
        let b = encode(&model, scope(), &tools(), &history, next).await;
        assert_eq!(a.to_string().replace(first, next), b.to_string());
        let r = rows(wire, &b);
        for n in 0..2 {
            for (j, tool) in ["alpha", "zulu"].into_iter().enumerate() {
                let id = format!("{}{n}", &tool[..1]);
                match wire {
                    Wire::Chat => {
                        assert_eq!(r[1 + n * 3]["tool_calls"][j]["id"], id);
                        assert_eq!(r[2 + n * 3 + j]["tool_call_id"], id);
                    }
                    Wire::Responses => {
                        assert_eq!(r[1 + n * 4 + j]["call_id"], id);
                        assert_eq!(r[3 + n * 4 + j]["call_id"], id);
                        assert_eq!(r[3 + n * 4 + j]["type"], "function_call_output");
                    }
                    Wire::Anthropic => {
                        assert_eq!(r[1 + n * 2]["content"][j]["id"], id);
                        assert_eq!(r[2 + n * 2]["content"][j]["tool_use_id"], id);
                        assert_eq!(r[2 + n * 2]["content"][j]["type"], "tool_result");
                        assert_eq!(r[4]["content"][2]["text"], next);
                    }
                    Wire::Gemini => {
                        assert_eq!(r[1 + n * 2]["parts"][j]["functionCall"]["name"], tool);
                        assert_eq!(r[2 + n * 2]["parts"][j]["functionResponse"]["name"], tool);
                        assert_eq!(r[4]["parts"][2]["text"], next);
                    }
                }
            }
        }
        assert_eq!(r.last().unwrap()["role"], "user");
        assert!(r.last().unwrap().to_string().contains(next));
    }
}

#[tokio::test]
async fn scoped_rotation_and_official_endpoint_allowlist() {
    let history = [json!({"role":"user","content":"question"})];
    for wire in WIRES {
        let mut model = model(wire);
        let tools = tools();
        let before = encode(
            &model,
            scope(),
            &tools,
            &history,
            "<state-delta>old-memory</state-delta>",
        )
        .await;
        let openai = matches!(wire, Wire::Chat | Wire::Responses);
        if openai {
            let key = before["prompt_cache_key"]
                .as_str()
                .unwrap()
                .strip_prefix("peer:v1:")
                .unwrap();
            assert_eq!(key.len(), 16);
            assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
        } else {
            assert!(before.get("prompt_cache_key").is_none());
        }
        let mut keys = std::collections::HashSet::new();
        for (new_scope, defs) in [
            (
                PromptScope {
                    bot_id: "another",
                    ..scope()
                },
                &tools,
            ),
            (
                PromptScope {
                    workspace_id: "another",
                    ..scope()
                },
                &tools,
            ),
            (
                PromptScope {
                    policy_revision: 3,
                    ..scope()
                },
                &tools,
            ),
            (
                PromptScope {
                    revocation_epochs: [1, 0],
                    ..scope()
                },
                &tools,
            ),
            (
                PromptScope {
                    memory_allowed: false,
                    ..scope()
                },
                &tools,
            ),
            (
                PromptScope {
                    memory_policy_epoch: 3,
                    ..scope()
                },
                &tools,
            ),
            (scope(), &json!([tools[1]])),
        ] {
            let after = encode(
                &model,
                new_scope,
                defs,
                &history,
                "<state-delta>safe</state-delta>",
            )
            .await;
            assert_ne!(
                digest(system(wire, &before).to_string().as_bytes()),
                digest(system(wire, &after).to_string().as_bytes())
            );
            assert!(!after.to_string().contains("old-memory"));
            if defs != &tools {
                assert!(!after.to_string().contains("zulu"));
            }
            if openai {
                assert_ne!(before["prompt_cache_key"], after["prompt_cache_key"]);
                assert!(keys.insert(after["prompt_cache_key"].clone()));
            }
        }
        model.generation.prompt_caching = Some(false);
        let disabled = encode(&model, scope(), &tools, &history, "delta").await;
        assert!(disabled.get("prompt_cache_key").is_none());
        assert!(!disabled.to_string().contains("cache_control"));
        model.generation.prompt_caching = Some(true);
        model
            .endpoint
            .set_host(Some("api.openai.com.proxy.invalid"))
            .unwrap();
        assert!(
            encode(&model, scope(), &tools, &history, "delta")
                .await
                .get("prompt_cache_key")
                .is_none()
        );
    }
}

#[test]
fn anthropic_live_system_note_stays_outside_the_cached_block() {
    let input = crate::model::wire::WireInput {
        model: "test",
        system: "volatile note",
        stable_system: Some("stable"),
        messages: &[json!({"role":"user","content":"question"})],
        tools: None,
        options: &Default::default(),
    };
    let body = crate::model::wire::encode_runtime(Wire::Anthropic, &input).unwrap();
    assert_eq!(
        body["system"],
        json!([
            {"type":"text","text":"stable","cache_control":{"type":"ephemeral"}},
            {"type":"text","text":"volatile note"}
        ])
    );
}
