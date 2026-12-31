//! Proof of the lossless representation change from an inline tray original
//! to an outbox containing workspace blobs. I/O stays outside the writer.
use super::{Error, Result, Value, WorkerDeliveryRow, normalized_inline_image};

/// The two borrows bind the check to the exact values used for the CAS.
/// This value cannot come from an RPC or be reused with a different message.
pub struct DeliveryPayload<'a> {
    message: Option<&'a Value>,
    claim: Option<&'a WorkerDeliveryRow>,
    verified_spills: bool,
    verified_original: bool,
}

impl<'a> DeliveryPayload<'a> {
    pub fn new(message: Option<&'a Value>, claim: Option<&'a WorkerDeliveryRow>) -> Self {
        Self {
            message,
            claim,
            verified_spills: false,
            verified_original: false,
        }
    }

    pub(in crate::matter) fn message(&self) -> Option<&'a Value> {
        self.message
    }

    pub(in crate::matter) fn claim(&self) -> Option<&'a WorkerDeliveryRow> {
        self.claim
    }

    /// The host resolves only its canonical workspace blob and verifies its
    /// digest and length. Compare the actual bytes in their original encoding,
    /// never a client path, thumbnail or an asserted digest.
    pub fn verify_spills(mut self, read: impl Fn(&str, &Value) -> Option<String>) -> Result<Self> {
        let (Some(row), Some(message)) = (self.claim, self.message) else {
            return Ok(self);
        };
        let Some(items) = message["attachments"].as_array() else {
            return Ok(self);
        };
        if !items.iter().any(|item| item.get("blobDigest").is_some()) {
            return Ok(self);
        }
        let original: Vec<Value> =
            serde_json::from_str(&row.attachments_json).map_err(|_| Error::Conflict)?;
        if message["surface"] != "desktop"
            || !matches_original(items, &original, |item| read(&row.scope, item))
        {
            return Err(Error::Conflict);
        }
        self.verified_spills = true;
        Ok(self)
    }

    /// Bind the original bytes to this exact claim/message pair outside the
    /// writer. Re-check the claim, original fingerprint and version inside it.
    pub fn verify_desktop(
        mut self,
        materialize: impl FnOnce(
            &str,
            &str,
            &peer_protocol::delivery_receipt::MainChatOriginal,
        ) -> Option<Vec<Value>>,
        read: impl Fn(&str, &Value) -> Option<String>,
    ) -> Result<Self> {
        let (Some(row), Some(message)) = (self.claim, self.message) else {
            return Ok(self);
        };
        let Some(original) =
            peer_protocol::delivery_receipt::MainChatOriginal::decode(&row.attachments_json)
        else {
            return self.verify_spills(read);
        };
        let items = match message.get("attachments") {
            Some(Value::Array(items)) => items.as_slice(),
            None => &[],
            _ => return Err(Error::Conflict),
        };
        let quotes = match message.get("quoteRefs") {
            Some(Value::Array(refs)) => refs.as_slice(),
            None => &[],
            _ => return Err(Error::Conflict),
        };
        if message["surface"] != "desktop"
            || message["content"] != row.body_text
            || message["inputId"] != row.delivery_id
            || items.len() != original.attachments.len()
            || quotes.len() != original.quote_refs.len()
            || !quotes
                .iter()
                .zip(&original.quote_refs)
                .all(|(v, s)| v.as_str() == Some(s.as_str()))
            || [
                "answerTo",
                "anchorRefs",
                "taskRefs",
                "attachmentRefs",
                "historyRef",
                "historySnapshotId",
                "historyConfirmed",
            ]
            .iter()
            .any(|key| message.get(key).is_some())
        {
            return Err(Error::Conflict);
        }
        let uploads = materialize(&row.scope, &row.target_id, &original).ok_or(Error::Conflict)?;
        Self::verify_uploads(items, &uploads, |saved| read(&row.scope, saved))?;
        self.verified_original = true;
        Ok(self)
    }

    /// Direct duplicate reads and queue handoff must agree on image spill
    /// equivalence. A name or a digest without the bytes never proves it.
    pub fn verify_uploads(
        items: &[Value],
        uploads: &[Value],
        read: impl Fn(&Value) -> Option<String>,
    ) -> Result<()> {
        if items.len() != uploads.len() {
            return Err(Error::Conflict);
        }
        for (saved, input) in items.iter().zip(uploads) {
            if saved == input {
                continue;
            }
            if saved["kind"] != "image"
                || saved.get("dataUrl").is_some()
                || saved["blobDigest"].as_str().is_none_or(str::is_empty)
                || saved["filePath"].as_str().is_none_or(str::is_empty)
            {
                return Err(Error::Conflict);
            }
            let url = read(saved).ok_or(Error::Conflict)?;
            let mut image = saved.clone();
            let fields = image.as_object_mut().ok_or(Error::Conflict)?;
            fields.remove("filePath");
            fields.remove("blobDigest");
            fields.insert("dataUrl".into(), Value::String(url));
            if &image != input {
                return Err(Error::Conflict);
            }
        }
        Ok(())
    }

    pub(super) fn verified_original(&self) -> bool {
        self.verified_original
    }

    pub(super) fn verified_spills(&self) -> bool {
        self.verified_spills
    }
}

fn matches_original(
    items: &[Value],
    original: &[Value],
    read: impl Fn(&Value) -> Option<String>,
) -> bool {
    items.len() == original.len()
        && items.iter().zip(original).all(|(item, tray)| {
            if item.get("blobDigest").is_none() {
                return normalized_inline_image(item, tray);
            }
            if item.as_object().is_none_or(|o| o.len() != 8)
                || item.get("dataUrl").is_some()
                || item.get("url").is_some()
                || item["filePath"].as_str().is_none_or(str::is_empty)
                || item["blobDigest"].as_str().is_none_or(str::is_empty)
            {
                return false;
            }
            let Some(data) = read(item) else { return false };
            let mut inline = item.clone();
            let fields = inline.as_object_mut().unwrap();
            fields.remove("blobDigest");
            fields.remove("filePath");
            fields.insert("dataUrl".into(), Value::String(data));
            normalized_inline_image(&inline, tray)
        })
}

#[test]
fn mixed_uploads_require_identical_ordered_contents_and_metadata() {
    use serde_json::json;
    let tray = |id: &str| {
        json!({
            "id":id, "kind":"image", "name":"same.png", "mimeType":"image/png",
            "sizeBytes":3, "dataUrl":"data:image/png;base64,AQID"
        })
    };
    let original = vec![tray("a"), tray("b")];
    let mut items = original.clone();
    for v in &mut items {
        v.as_object_mut().unwrap().remove("sizeBytes");
        v["size"] = 3.into();
        v["sourceKind"] = "user_upload".into();
    }
    items[1].as_object_mut().unwrap().remove("dataUrl");
    items[1]["filePath"] = "generated.png".into();
    items[1]["blobDigest"] = "expected".into();
    let read = |_: &Value| Some("data:image/png;base64,AQID".to_owned());
    assert!(matches_original(&items, &original, read));
    assert!(!matches_original(&items, &original, |_| None));
    assert!(!matches_original(&items, &original, |_| Some(
        "data:image/png;base64,AQIE".into()
    )));
    assert!(!matches_original(&items[1..], &original, read));
    let mut reversed = original.clone();
    reversed.reverse();
    assert!(!matches_original(&items, &reversed, read));
    for (field, wrong) in [
        ("id", json!("a")),
        ("name", json!("not-same.png")),
        ("size", json!(4)),
        ("sourceKind", json!("url")),
        ("mimeType", json!("image/jpeg")),
        ("dataUrl", json!("data:image/png;base64,AQID")),
        ("unrecognized", json!(true)),
    ] {
        let mut altered = items.clone();
        altered[1][field] = wrong;
        assert!(!matches_original(&altered, &original, read), "{field}");
    }
}
