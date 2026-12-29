//! Only the transport is synthetic. The usual admission, streaming decoder,
//! cancellation, conversation and queue all run in the signed app.
use super::{ModelError, NativeModel};
use bytes::Bytes;
use hyper::body::{Body, Frame};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::time::{Sleep, sleep};

struct LocalReply {
    parts: VecDeque<Bytes>,
    next: Pin<Box<Sleep>>,
    interval: Duration,
}

impl Body for LocalReply {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.parts.is_empty() {
            return Poll::Ready(None);
        }
        std::task::ready!(self.next.as_mut().poll(cx));
        let part = self.parts.pop_front().map(|p| Ok(Frame::data(p)));
        let wait = if self.parts.len() == 1 {
            Duration::from_millis(100)
        } else {
            self.interval
        };
        self.next = Box::pin(sleep(wait));
        Poll::Ready(part)
    }
}

// Never reflect hidden context, history or data URLs into a reply.
fn request_info(body: &Value) -> (usize, bool) {
    let user = body["messages"]
        .as_array()
        .and_then(|ms| ms.iter().rev().find(|m| m["role"] == "user"));
    let content = user.map_or(&Value::Null, |m| &m["content"]);
    let mut images = 0;
    let slow = |s: &str| s.contains("排队") || s.contains("慢一点");
    let mut longer = content.as_str().is_some_and(slow);
    if let Some(parts) = content.as_array() {
        for part in parts {
            match part["type"].as_str() {
                Some("image_url") => images += 1,
                Some("text") => longer |= part["text"].as_str().is_some_and(slow),
                _ => (),
            }
        }
    }
    (images, longer)
}

pub(super) fn response(model: &NativeModel, body: &[u8]) -> Result<reqwest::Response, ModelError> {
    let invalid = || ModelError::new("local_simulation_only");
    if model.model != "R46 本机模拟"
        || model.endpoint.as_str() != "http://127.0.0.1:1/v1/chat/completions"
        || model.wire != super::wire::Wire::Chat
    {
        return Err(invalid());
    }
    let request = serde_json::from_slice(body).map_err(|_| invalid())?;
    let (images, longer) = request_info(&request);
    let seconds = if longer { 30 } else { 8 };
    let intro = match images {
        0 => "本机模拟回复。".to_owned(),
        count => format!("本机模拟回复。本轮输入中有 {count} 张图片。"),
    };
    let mut parts = VecDeque::new();
    for text in [
        intro,
        format!("这次回复约需 {seconds} 秒。"),
        "你可以继续输入消息，".into(),
        "在输入框上方调整发送顺序，".into(),
        "也可以取回编辑或删除。".into(),
    ] {
        let delta = json!({"id":"chatcmpl-r46","choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]});
        parts.push_back(Bytes::from(format!("data: {delta}\n\n")));
    }
    let end =
        json!({"id":"chatcmpl-r46","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
    parts.push_back(Bytes::from(format!("data: {end}\n\ndata: [DONE]\n\n")));
    let local = LocalReply {
        parts,
        next: Box::pin(sleep(Duration::from_millis(120))),
        interval: Duration::from_millis(seconds * 250),
    };
    http::Response::builder()
        .header("content-type", "text/event-stream")
        .body(reqwest::Body::wrap(local))
        .map(reqwest::Response::from)
        .map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_user_turn_affects_the_simulated_reply() {
        let body = json!({"messages":[{"role":"user","content":"排队"},
            {"role":"assistant","content":"慢一点"},
            {"role":"user","content":[{"type":"image_url","image_url":{}},
                {"type":"text","text":"这条"},{"type":"image_url","image_url":{}}]}]});
        assert_eq!(request_info(&body), (2, false));
        assert_eq!(
            request_info(&json!({"messages":[{"role":"user","content":"排队"}]})),
            (0, true)
        );
    }
}
