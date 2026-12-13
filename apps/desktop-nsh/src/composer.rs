use crate::{
    companion_store::{self as store, Bot, Pending},
    session::{Session, call, id, rows, string},
};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use nsh_core::prelude::*;
use serde_json::{Value as V, json};
use std::{fs, io::Read, path::Path};

#[derive(Clone, Copy)]
pub struct Composer {
    pub files: Signal<Vec<String>>,
    pub probes: Signal<Vec<V>>,
    pub queued: Signal<Vec<V>>,
    pub picker: Signal<bool>,
    pub runtime: Signal<String>,
    pub model: Signal<String>,
    pub effort: Signal<String>,
    pub inflight: Signal<String>,
    pub operations: Signal<Vec<Pending>>,
    pub approval: Signal<V>,
    pub menu: Signal<bool>,
}
impl Composer {
    pub fn new() -> Self {
        Self {
            files: signal(vec![]),
            probes: signal(vec![]),
            queued: signal(vec![]),
            picker: signal(false),
            runtime: signal(String::new()),
            model: signal(String::new()),
            effort: signal(String::new()),
            inflight: signal(String::new()),
            operations: signal(vec![]),
            approval: signal(V::Null),
            menu: signal(false),
        }
    }
    pub fn selected(self) -> Option<V> {
        self.probes.with(|all| {
            all.iter()
                .find(|p| p["instanceId"] == self.runtime.get())
                .cloned()
        })
    }
}
pub fn models(probe: &V) -> Vec<V> {
    let routed = rows(&probe["routingModels"]);
    if !routed.is_empty() {
        return routed;
    }
    rows(&probe["capabilities"]["models"])
        .into_iter()
        .filter(|v| v.is_string())
        .map(|v| json!({"id":v,"label":v,"reasoningEffortLevels":probe["capabilities"]["efforts"]}))
        .collect()
}
fn upload(paths: &[String]) -> Result<Vec<V>, &'static str> {
    let mut total = 0;
    let mut result = vec![];
    for path in paths {
        let p = Path::new(path);
        let name = p.file_name().and_then(|n| n.to_str()).ok_or("附件名无效")?;
        let mime = match p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase()
            .as_str()
        {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "heic" => "image/heic",
            "avif" => "image/avif",
            "tif" | "tiff" => "image/tiff",
            "bmp" => "image/bmp",
            _ => "text/plain",
        };
        let image = mime.starts_with("image/");
        let limit = if image { 32 * 1024 * 1024 } else { 512 * 1024 };
        if !p.is_file() || !p.is_absolute() || p.is_symlink() {
            return Err("请移除无效附件后重试");
        }
        let mut data = Vec::new();
        fs::File::open(p)
            .and_then(|f| f.take(limit + 1).read_to_end(&mut data))
            .map_err(|_| "无法读取附件")?;
        total += data.len();
        if data.len() > limit as usize || total > 32 * 1024 * 1024 || paths.len() > 100 {
            return Err("附件最多 100 个，合计 32 MiB，每份文本上限 512 KiB");
        }
        let mut v = json!({"name":name,"id":id(),"sourceKind":"user_upload","mimeType":mime,"size":data.len()});
        if image {
            if data.is_empty() {
                return Err("图片为空");
            }
            v["kind"] = json!("image");
            v["dataUrl"] = json!(format!(
                "data:{mime};base64,{}",
                BASE64_STANDARD.encode(data)
            ));
        } else {
            if data.contains(&0) {
                return Err("仅支持图片和 UTF-8 文本文件");
            }
            v["kind"] = json!("text");
            v["text"] = json!(String::from_utf8(data).map_err(|_| "仅支持图片和 UTF-8 文本文件")?);
        }
        result.push(v);
    }
    Ok(result)
}
impl Session {
    pub fn bot_id(self) -> String {
        string(&self.scope()["workspaceId"])
    }
    pub fn persist(self) -> bool {
        let bot = self.bot_id();
        if bot.is_empty() {
            return false;
        }
        let c = self.composer;
        let state = Bot {
            scroll_anchor: self.timeline.anchor.get_untracked(),
            draft_text: self.draft.get_untracked(),
            draft_attachments: c.files.get_untracked(),
            preferred_runtime_id: c.runtime.get_untracked(),
            preferred_model_id: c.model.get_untracked(),
            preferred_reasoning_effort: c.effort.get_untracked(),
            pending_operations: c.operations.get_untracked(),
        };
        if store::update(|st| {
            st.theme = if self.dark.get_untracked() {
                "obsidian"
            } else {
                "paper"
            }
            .into();
            st.last_active_bot_id = bot.clone();
            st.bots.insert(bot, state);
        })
        .is_err()
        {
            self.status.set("无法保存本地草稿，已暂停提交".into());
            return false;
        }
        true
    }
    pub fn restore_bot(self) {
        let c = self.composer;
        let mut b = store::get(|st| st.bots.get(&self.bot_id()).cloned().unwrap_or_default());
        let count = b.draft_attachments.len();
        b.draft_attachments
            .retain(|path| Path::new(path).is_file() && !Path::new(path).is_symlink());
        if count != b.draft_attachments.len() {
            self.status.set("部分附件已失效，请重新选择".into())
        }
        self.draft.set(b.draft_text);
        c.files.set(b.draft_attachments);
        c.picker.set(false);
        c.menu.set(false);
        c.approval.set(V::Null);
        c.queued.set(vec![]);
        if b.pending_operations
            .iter()
            .any(|o| o.decision_card.is_some())
        {
            self.status
                .set("先前的卡片操作尚未确认，请核对最新状态。".into())
        }
        c.operations.set(b.pending_operations);
        c.inflight.set(String::new());
        if b.preferred_runtime_id.is_empty() {
            let p = self.active.get_untracked();
            let runtime = &p["activeRuntimeBinding"];
            c.runtime.set(string(&runtime["instanceId"]));
            c.model.set(string(&runtime["model"]));
            c.effort.set(string(&runtime["effort"]));
        } else {
            c.runtime.set(b.preferred_runtime_id);
            c.model.set(b.preferred_model_id);
            c.effort.set(b.preferred_reasoning_effort);
        }
        self.timeline.reset(b.scroll_anchor);
        self.persist();
    }
    pub fn choose_model(self, probe: &V, model: &V) {
        let c = self.composer;
        if probe["admitted"] != true || !models(probe).contains(model) {
            return;
        }
        c.runtime.set(string(&probe["instanceId"]));
        c.model.set(string(&model["id"]));
        c.effort.set(string(&model["defaultReasoningEffort"]));
        self.persist();
    }
    pub fn add_file(self, path: String) {
        if !Path::new(&path).is_file() || Path::new(&path).is_symlink() {
            self.status.set("未找到可读文件".into());
            return;
        }
        self.composer.files.update(|files| {
            if !files.contains(&path) {
                files.push(path)
            }
        });
        self.persist();
    }
    pub fn drop_files(self, uris: &[String]) {
        for uri in uris {
            if let Some(path) = uri.strip_prefix("file://") {
                let home = std::env::var("HOME").unwrap_or_default();
                if std::env::args().any(|a| a == "--interactive")
                    || path == format!("{home}/studio/sample.png")
                {
                    self.add_file(path.to_owned())
                }
            }
        }
    }
    pub fn send(self) {
        let c = self.composer;
        let draft = self.draft.get_untracked();
        if self.composing.get_untracked()
            || self.waiting.get_untracked()
            || draft.trim().is_empty()
            || !self.ready.get_untracked()
            || !c.inflight.get_untracked().is_empty()
        {
            return;
        }
        let files = c.files.get_untracked();
        let mut req = self.scope();
        if !files.is_empty() {
            match upload(&files) {
                Ok(a) => req["attachments"] = V::Array(a),
                Err(e) => {
                    self.status.set(e.into());
                    return;
                }
            }
        }
        if !c.runtime.get_untracked().is_empty() {
            let Some(p) = c.selected().filter(|p| p["admitted"] == true) else {
                self.status.set("所选引擎尚不可用，请重新选择".into());
                return;
            };
            let mut binding = json!({"kind":p["kind"],"instanceId":p["instanceId"]});
            if p["kind"] == "acp" {
                binding["acpProductId"] = p["manifestId"].clone()
            }
            if !c.model.get_untracked().is_empty() {
                binding["model"] = json!(c.model.get_untracked())
            }
            if !c.effort.get_untracked().is_empty() {
                binding["effort"] = json!(c.effort.get_untracked())
            }
            req["runtimeOverride"] = binding;
        }
        let operation = id();
        let pending = Pending {
            operation_id: operation.clone(),
            decision_card: None,
            summary: draft.clone(),
            attachments: files,
            conversation_id: string(&req["conversationId"]),
        };
        c.operations.update(|ops| ops.push(pending));
        if !self.persist() {
            c.operations
                .update(|ops| ops.retain(|o| o.operation_id != operation));
            return;
        }
        self.status.set(String::new());
        c.inflight.set(operation.clone());
        self.waiting.set(true);
        req["inputId"] = json!(operation);
        req["surface"] = json!("desktop");
        req["text"] = json!(draft);
        call("project.bot.submitInput", req);
        println!("{}", json!({"enqueued":c.inflight.get_untracked()}));
    }
    pub fn stop_response(self) {
        let turn = self.turn.get_untracked();
        if !turn.is_empty() && self.waiting.get_untracked() {
            call(
                "project.bot.stopResponse",
                json!({"workspaceId":self.bot_id(),"turnId":turn}),
            );
        }
    }
    pub fn submit_decision(self, method: &'static str, card: &V, mut params: V) {
        let Some(card_id) = card["cardId"].as_str() else {
            return;
        };
        let operation = params["operationId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(id);
        // Older approval payloads only accept their projected fields. Correlate
        // them locally without changing the decision or its duration.
        params["_decision"] = json!(operation);
        let pending = Pending {
            operation_id: operation.clone(),
            decision_card: Some(card_id.into()),
            summary: string(params.get("action").unwrap_or(&params["decision"])),
            attachments: vec![],
            conversation_id: string(&self.scope()["conversationId"]),
        };
        self.composer.operations.update(|ops| ops.push(pending));
        if !self.persist() {
            self.composer
                .operations
                .update(|ops| ops.retain(|o| o.operation_id != operation));
            return;
        }
        self.deciding.set(true);
        call(method, params)
    }
    pub fn settle(self, operation: &str, confirmed: bool) {
        let c = self.composer;
        let Some(p) = c
            .operations
            .get_untracked()
            .into_iter()
            .find(|p| p.operation_id == operation)
        else {
            return;
        };
        if confirmed
            && p.decision_card.is_none()
            && p.summary == self.draft.get_untracked()
            && p.attachments == c.files.get_untracked()
        {
            self.draft.set(String::new());
            c.files.set(vec![]);
        }
        c.operations
            .update(|ops| ops.retain(|o| o.operation_id != operation));
        self.persist();
    }
    pub fn reconcile(self, page: &V) {
        let c = self.composer;
        if page["ok"] != true
            || !page["pendingInputs"].is_array()
            || !page["pendingInputsErrorCode"].is_null()
        {
            return;
        }
        c.queued.set(rows(&page["pendingInputs"]));
        for op in c.operations.get_untracked() {
            if op.decision_card.is_some()
                || op.operation_id == c.inflight.get_untracked()
                || self.scope()["conversationId"] != op.conversation_id
            {
                continue;
            }
            let recorded = rows(&page["pendingInputs"])
                .iter()
                .chain(rows(&page["messages"]).iter())
                .any(|m| {
                    m["inputId"] == op.operation_id
                        || m["id"] == format!("input-{}", op.operation_id)
                })
                || self
                    .messages
                    .with_untracked(|ms| ms.iter().any(|m| m["inputId"] == op.operation_id));
            if recorded {
                self.settle(&op.operation_id, true);
                self.status.set("已核对，消息已接收".into());
                self.history();
            } else {
                self.status
                    .set("未查到提交记录，草稿已保留。请核对后决定是否重新发送。".into());
            }
            println!(
                "{}",
                json!({"reconciled":recorded,"operationId":op.operation_id})
            );
        }
    }
}
#[test]
fn attachment_limits() {
    let p = std::env::temp_dir().join(id());
    let paths = [p.to_str().unwrap().to_owned()];
    assert!(upload(&paths).is_err());
    fs::write(&p, "中文").unwrap();
    assert_eq!(upload(&paths).unwrap()[0]["size"], 6);
    fs::write(&p, vec![1; 512 * 1024 + 1]).unwrap();
    assert!(upload(&paths).is_err());
    fs::remove_file(p).unwrap();
}
