//! Request-local browser tool results. Only owner-checked artifact reads can supply pixels.
use super::{ModelError, Wire, WireInput, check_limit, encode_runtime, result_text};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use peer_store::{ToolArtifactRef, ToolArtifactStore, browser_image::ImageAccess};
use serde_json::{Value, json};

pub struct BrowserResult<'a> {
    pub artifact: &'a ToolArtifactRef,
    pub access: ImageAccess<'a>,
    pub provider_call_id: &'a str,
    pub text_only: bool,
}

pub(in crate::model) fn text_only(content: &Value) -> Result<Value, ModelError> {
    Ok(json!(
        json!({"summary":result_text(content)?,"diagnostic":"VISION_UNSUPPORTED_TEXT_ONLY"})
            .to_string()
    ))
}

struct View {
    slot: String,
    call: String,
    text: String,
    image: Option<(String, String)>,
}

impl View {
    fn apply(&self, wire: Wire, body: &mut Value) -> Result<(), ModelError> {
        let mut count = 0;
        match wire {
            Wire::Chat => {
                for m in body["messages"].as_array_mut().into_iter().flatten() {
                    if m["role"] == "tool"
                        && m["tool_call_id"] == self.call
                        && m["content"] == self.slot
                    {
                        m["content"] = json!(self.text);
                        count += 1;
                    }
                }
            }
            Wire::Responses => {
                for m in body["input"].as_array_mut().into_iter().flatten() {
                    if m["type"] == "function_call_output"
                        && m["call_id"] == self.call
                        && m["output"] == self.slot
                    {
                        m["output"] = match &self.image {
                            Some((mime, data)) => {
                                json!([{"type":"input_text","text":self.text},{"type":"input_image","image_url":format!("data:{mime};base64,{data}")}])
                            }
                            None => json!(self.text),
                        };
                        count += 1;
                    }
                }
            }
            Wire::Anthropic => {
                for m in body["messages"].as_array_mut().into_iter().flatten() {
                    for part in m["content"].as_array_mut().into_iter().flatten() {
                        if part["type"] == "tool_result"
                            && part["tool_use_id"] == self.call
                            && part["content"] == self.slot
                        {
                            part["content"] = match &self.image {
                                Some((mime, data)) => {
                                    json!([{"type":"text","text":self.text},{"type":"image","source":{"type":"base64","media_type":mime,"data":data}}])
                                }
                                None => json!(self.text),
                            };
                            count += 1;
                        }
                    }
                }
            }
            Wire::Gemini => {
                let has_native_id = body["contents"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|m| m["parts"].as_array().into_iter().flatten())
                    .any(|p| {
                        p["functionCall"]["name"] == "browser_observe"
                            && p["functionCall"]["id"] == self.call
                    });
                for m in body["contents"].as_array_mut().into_iter().flatten() {
                    for part in m["parts"].as_array_mut().into_iter().flatten() {
                        let Some(result) = part.get_mut("functionResponse") else {
                            continue;
                        };
                        if result["name"] == "browser_observe"
                            && result["response"]["result"] == self.slot
                        {
                            result["response"]["result"] = json!(self.text);
                            if has_native_id {
                                result["id"] = json!(self.call);
                            }
                            if let Some((mime, data)) = &self.image {
                                result["parts"] =
                                    json!([{"inlineData":{"mimeType":mime,"data":data}}]);
                            }
                            count += 1;
                        }
                    }
                }
            }
        }
        if count != 1 {
            return Err(ModelError::new("browser_tool_call_binding_invalid"));
        }
        Ok(())
    }
}

/// Takes already lowered messages, before serialization or transport. History and saved
/// checkpoints keep the original artifact reference. Unavailable pixels yield a text receipt.
pub fn encode_browser_results(
    wire: Wire,
    input: &WireInput<'_>,
    store: &ToolArtifactStore,
    results: &[BrowserResult<'_>],
    cancel: &impl Fn() -> bool,
) -> Result<Value, ModelError> {
    encode_with_receipts(wire, input, store, results, cancel).map(|(body, _)| body)
}

pub(crate) fn encode_with_receipts(
    wire: Wire,
    input: &WireInput<'_>,
    store: &ToolArtifactStore,
    results: &[BrowserResult<'_>],
    cancel: &impl Fn() -> bool,
) -> Result<(Value, Vec<String>), ModelError> {
    let invalid = || ModelError::new("browser_tool_call_binding_invalid");
    let mut messages = input.messages.to_vec();
    let mut views = Vec::new();
    let mut used = std::collections::HashSet::new();
    for result in results {
        let call = result.provider_call_id;
        if call.is_empty() || !used.insert(call) {
            return Err(invalid());
        }
        let mut matching = messages.iter_mut().filter(|m| {
            m["role"] == "tool" && m["name"] == "browser_observe" && m["tool_call_id"] == call
        });
        let message = matching.next().ok_or_else(invalid)?;
        if matching.next().is_some() {
            return Err(invalid());
        }
        let text = result_text(&message["content"])?;
        let image = if wire == Wire::Chat || result.text_only {
            None
        } else {
            store
                .read_browser_pixels(result.artifact, &result.access, cancel)
                .ok()
                .map(|(e, pixels)| (e.actual_mime, STANDARD.encode(pixels)))
        };
        if cancel() {
            return Err(ModelError::new("CANCELLED"));
        }
        let text = if image.is_none() {
            json!({"summary":text,"diagnostic":"VISION_UNSUPPORTED_TEXT_ONLY"}).to_string()
        } else {
            text
        };
        let slot = uuid::Uuid::new_v4().to_string();
        message["content"] = json!(slot);
        views.push(View {
            slot,
            call: call.to_owned(),
            text,
            image,
        });
    }
    let mut body = encode_runtime(
        wire,
        &WireInput {
            messages: &messages,
            ..*input
        },
    )?;
    let included = views
        .iter()
        .filter(|v| v.image.is_some())
        .map(|v| v.call.clone())
        .collect();
    for view in views {
        view.apply(wire, &mut body)?;
    }
    check_limit(&body)?;
    Ok((body, included))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::wire::GenerationOptions;
    use peer_store::browser_image::{ImageCapture, SensitivityClass};
    use std::io::Cursor;

    #[test]
    fn distinct_ids_restore_real_pixels_and_revocation_has_zero_image_bytes() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("conversations");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("turn.jsonl"), "{}").unwrap();
        let store = ToolArtifactStore::new(home.path());
        let rgb = image::RgbImage::from_pixel(4, 2, image::Rgb([13, 77, 141]));
        let mut png = Cursor::new(Vec::new());
        rgb.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = png.into_inner();
        let artifact = store
            .publish_browser_image(
                ImageCapture {
                    owner_bot_id: "bot".into(),
                    conversation_id: "turn".into(),
                    tool_call_id: "core-7".into(),
                    grant_id: "grant".into(),
                    document_epoch: 1,
                    logical_width: 4,
                    logical_height: 2,
                    dpr: 1.,
                    crop_scale_transform: [1., 0., 0., 1., 0., 0.],
                    sensitivity_class: SensitivityClass::D2,
                    expires_at: i64::MAX,
                },
                &png,
                Some(&png),
                &|| false,
            )
            .unwrap();
        let granted = std::cell::Cell::new(true);
        let grant = |id: &str| id == "grant" && granted.get();
        let source = BrowserResult {
            artifact: &artifact,
            access: ImageAccess {
                owner_bot_id: "bot",
                conversation_id: "turn",
                tool_call_id: "core-7",
                grant_active: &grant,
            },
            provider_call_id: "provider-1",
            text_only: false,
        };
        let messages = [
            json!({"role":"assistant","content":null,"tool_calls":[{"id":"provider-1","type":"function","function":{"name":"browser_observe","arguments":"{}"}}]}),
            json!({"role":"tool","name":"browser_observe","tool_call_id":"provider-1","content":"AX summary"}),
        ];
        let options = GenerationOptions::default();
        let input = WireInput {
            model: "fixture",
            system: "",
            stable_system: None,
            messages: &messages,
            tools: None,
            options: &options,
        };
        for wire in [Wire::Chat, Wire::Responses, Wire::Anthropic, Wire::Gemini] {
            let encode = || {
                encode_browser_results(wire, &input, &store, std::slice::from_ref(&source), &|| {
                    false
                })
                .unwrap()
            };
            granted.set(true);
            let body = encode();
            let encoded = match wire {
                Wire::Responses => body
                    .pointer("/input/1/output/1/image_url")
                    .and_then(Value::as_str)
                    .and_then(|s| s.strip_prefix("data:image/png;base64,")),
                Wire::Anthropic => body
                    .pointer("/messages/1/content/0/content/1/source/data")
                    .and_then(Value::as_str),
                Wire::Gemini => body
                    .pointer("/contents/1/parts/0/functionResponse/parts/0/inlineData/data")
                    .and_then(Value::as_str),
                Wire::Chat => None,
            };
            if wire != Wire::Chat {
                let bytes = STANDARD
                    .decode(encoded.expect("native image block"))
                    .unwrap();
                assert_eq!(bytes, png);
                assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgb8(), rgb);
            } else {
                assert!(body.to_string().contains("VISION_UNSUPPORTED_TEXT_ONLY"));
                assert!(
                    body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|m| m["role"] != "user")
                );
            }
            granted.set(false);
            let denied = encode().to_string();
            assert!(denied.contains("VISION_UNSUPPORTED_TEXT_ONLY"));
            assert!(!denied.contains(&STANDARD.encode(&png)));
        }
    }
    #[test]
    fn unsigned_gemini_checkpoint_cannot_become_a_user_message() {
        let options = GenerationOptions::default();
        let messages = [
            json!({"role":"assistant","content":null,"tool_calls":[{"type":"function","id":"native-1","function":{"name":"browser_observe","arguments":"{}"}}]}),
            json!({"role":"tool","name":"browser_observe","tool_call_id":"native-1","content":"AX summary"}),
        ];
        let input = WireInput {
            model: "gemini-3-pro",
            system: "",
            stable_system: None,
            messages: &messages,
            tools: None,
            options: &options,
        };
        let failure = encode_runtime(Wire::Gemini, &input).unwrap_err();
        assert_eq!(failure.code, "browser_provider_continuation_unavailable");
    }
}
