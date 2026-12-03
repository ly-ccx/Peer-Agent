//! Input dispatch uses session-local CSS coordinates and host-owned node identities.
use crate::{
    BrowserError, CancellationToken, managed::ManagedTarget, observation::RefBinding,
    supervisor::command, transport::Method,
};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, BrowserError>;
pub enum Action<'a> {
    Upload(&'a crate::transfer::UploadSelection),
    CanvasClick {
        x: i32,
        y: i32,
        capture_call: &'a str,
        viewport: [u32; 2],
        dpr: f64,
    },
    Click,
    DoubleClick,
    Hover,
    Type(&'a str),
    Key(&'a str),
    Drag {
        destination: &'a str,
    },
    Check(bool),
    Select(&'a str),
    Scroll {
        x: i32,
        y: i32,
    },
}
pub struct ActionTarget<'a> {
    pub handle: &'a str,
    pub revision: u64,
    pub grant_generation: u64,
}
fn key_chord(chord: &str) -> Result<(Vec<(&str, u8)>, &str)> {
    let mut keys = chord.rsplitn(2, '+');
    let key = keys.next().ok_or(BrowserError::UnsupportedCapability)?;
    let prefix = keys.next();
    let mut modifiers = Vec::new();
    let mut mask = 0;
    if let Some(prefix) = prefix {
        for modifier in prefix.split('+') {
            let bit = match modifier {
                "Control" => 2,
                "Meta" => 4,
                "Shift" => 8,
                _ => return Err(BrowserError::UnsupportedCapability),
            };
            if mask & bit != 0 || mask & 6 != 0 && bit & 6 != 0 {
                return Err(BrowserError::UnsupportedCapability);
            }
            mask |= bit;
            modifiers.push((modifier, bit));
        }
    }
    let allowed = match key {
        "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" => true,
        "Enter" | "Escape" | "Tab" | "Backspace" | "Delete" | " " => mask == 0 || mask == 8,
        "a" => mask == 2 || mask == 4,
        _ => false,
    };
    if allowed {
        Ok((modifiers, key))
    } else {
        Err(BrowserError::UnsupportedCapability)
    }
}

struct Node<'a> {
    target: &'a ManagedTarget,
    binding: RefBinding,
    object: String,
}
impl Node<'_> {
    async fn call(
        &self,
        script: &'static str,
        args: &[Value],
        c: &CancellationToken,
    ) -> Result<Value> {
        let args: Vec<_> = args.iter().map(|v| json!({"value":v})).collect();
        let reply=command(&self.target.transport,&self.binding.target,Method::CallOn,json!({
            "objectId":self.object,"functionDeclaration":script,"returnByValue":true,"awaitPromise":true,"arguments":args
        }),c).await?;
        if reply["exceptionDetails"].is_object() {
            return Err(BrowserError::StaleElementRef);
        }
        Ok(reply["result"]["value"].clone())
    }
    async fn geometry(&self, upload: bool, c: &CancellationToken) -> Result<Value> {
        let p = self
            .call(
                include_str!("geometry.js"),
                &[json!(!self.binding.root_frame), json!(upload)],
                c,
            )
            .await?;
        match p["error"].as_str() {
            Some("transfer") => Err(BrowserError::TransferRequired),
            Some("sensitive") => Err(BrowserError::SensitiveControl),
            Some("stale") => Err(BrowserError::StaleElementRef),
            Some(_) => Err(BrowserError::UnstableOrObstructed),
            None if p["x"].is_number() && p["y"].is_number() => {
                self.check_frame_hit(&p, c).await?;
                Ok(p)
            }
            _ => Err(BrowserError::Protocol),
        }
    }
    async fn check_frame_hit(&self, point: &Value, c: &CancellationToken) -> Result<()> {
        let main = self
            .target
            .supervisor
            .documents()?
            .into_iter()
            .find(|d| d.main)
            .ok_or(BrowserError::Disconnected)?;
        if self.binding.target == main.target {
            return Ok(());
        }
        let frames = self.target.frames(c).await?;
        let mut frame = frames
            .iter()
            .find(|f| f.target == self.binding.target && f.root_frame)
            .ok_or(BrowserError::StaleElementRef)?;
        let mut x = point["x"].as_f64().ok_or(BrowserError::Protocol)?;
        let mut y = point["y"].as_f64().ok_or(BrowserError::Protocol)?;
        for _ in 0..frames.len() {
            let ctx = crate::observation::world(self.target, &frame.target, &frame.id, c).await?;
            let view = crate::observation::viewport(self.target, &frame.target, ctx, c).await?;
            self.target.proxy.check_request(&frame.url, "GET").await?;
            let mut parent = None;
            for candidate in &frames {
                if candidate.id == frame.id
                    || frame.parent.as_ref().is_some_and(|id| id != &candidate.id)
                {
                    continue;
                }
                // Resolve the physical embedding element in its own document.
                if self
                    .target
                    .proxy
                    .check_request(&candidate.url, "GET")
                    .await
                    .is_err()
                {
                    continue;
                }
                let owner = command(
                    &self.target.transport,
                    &candidate.target,
                    Method::FrameOwner,
                    json!({"frameId":frame.id}),
                    c,
                )
                .await;
                let Ok(owner) = owner else { continue };
                let Some(backend) = owner["backendNodeId"].as_i64() else {
                    continue;
                };
                let context =
                    crate::observation::world(self.target, &candidate.target, &candidate.id, c)
                        .await?;
                let object = command(
                    &self.target.transport,
                    &candidate.target,
                    Method::Resolve,
                    json!({"backendNodeId":backend,"executionContextId":context}),
                    c,
                )
                .await?;
                let Some(id) = object["object"]["objectId"].as_str() else {
                    continue;
                };
                let projected=command(&self.target.transport,&candidate.target,Method::CallOn,json!({
                    "objectId":id,"functionDeclaration":include_str!("frame_hit.js"),"returnByValue":true,
                    "arguments":[{"value":x},{"value":y},{"value":view.width},{"value":view.height}]
                }),c).await;
                let _ = command(
                    &self.target.transport,
                    &candidate.target,
                    Method::Release,
                    json!({"objectId":id}),
                    c,
                )
                .await;
                let reply = projected?;
                let value = &reply["result"]["value"];
                if value == "different_document" {
                    continue;
                }
                let Some((next_x, next_y)) = value[0].as_f64().zip(value[1].as_f64()) else {
                    return Err(BrowserError::UnstableOrObstructed);
                };
                parent = Some((candidate, next_x, next_y));
                break;
            }
            let (next, next_x, next_y) = parent.ok_or(BrowserError::UnstableOrObstructed)?;
            if next.target == main.target && next.root_frame {
                return Ok(());
            }
            frame = next;
            x = next_x;
            y = next_y;
        }
        Err(BrowserError::UnstableOrObstructed)
    }

    async fn release(&self, c: &CancellationToken) {
        let _ = command(
            &self.target.transport,
            &self.binding.target,
            Method::Release,
            json!({"objectId":self.object}),
            c,
        )
        .await;
    }
    async fn current(&self, c: &CancellationToken) -> Result<()> {
        if c.is_cancelled() {
            return Err(BrowserError::Cancelled);
        }
        self.target
            .proxy
            .check_request(&self.binding.url, "GET")
            .await?;
        if self.binding.document_epoch != self.target.supervisor.document_epoch()? {
            return Err(BrowserError::StaleElementRef);
        }
        Ok(())
    }
    async fn input(&self, method: Method, params: Value, c: &CancellationToken) -> Result<()> {
        self.current(c).await?;
        command(
            &self.target.transport,
            &self.binding.target,
            method,
            params,
            c,
        )
        .await
        .map(|_| ())
    }
    async fn mouse(&self, p: &Value, kind: &str, count: u8, c: &CancellationToken) -> Result<()> {
        let mut args = json!({"type":kind,"x":p["x"],"y":p["y"]});
        if kind != "mouseMoved" {
            args["button"] = json!("left");
            args["clickCount"] = json!(count);
        }
        self.input(Method::Mouse, args, c).await
    }
    async fn chord(&self, chord: &str, c: &CancellationToken) -> Result<()> {
        let (modifiers, key) = key_chord(chord)?;
        let mut flags = 0u8;
        let mut held = 0;
        let send = async |kind: &str, key: &str, flags: u8| {
            let mut event = json!({"type":kind,"key":key,"modifiers":flags});
            let shortcut = if cfg!(target_os = "macos") { 4 } else { 2 };
            if kind == "keyDown" && key == "a" && flags == shortcut {
                event["commands"] = json!(["selectAll"]);
            }
            self.input(Method::Key, event, c).await
        };
        let result = async {
            for &(modifier, bit) in &modifiers {
                flags |= bit;
                send("keyDown", modifier, flags).await?;
                held += 1;
            }
            send("keyDown", key, flags).await?;
            held += 1;
            send("keyUp", key, flags).await?;
            held -= 1;
            for &(modifier, bit) in modifiers.iter().rev() {
                flags &= !bit;
                send("keyUp", modifier, flags).await?;
                held -= 1;
            }
            Ok(())
        }
        .await;
        if result == Err(BrowserError::Unknown) || result.is_err() && held > 0 {
            return Err(BrowserError::Unknown);
        }
        result
    }

    async fn perform(
        &self,
        action: Action<'_>,
        approve_submit: bool,
        c: &CancellationToken,
    ) -> Result<Value> {
        if let Action::CanvasClick {
            x,
            y,
            capture_call,
            viewport,
            dpr,
        } = action
        {
            self.target
                .check_screenshot(self.binding.snapshot_rev, capture_call)?;
            if !self.binding.canvas
                || self.binding.viewport.width != f64::from(viewport[0])
                || self.binding.viewport.height != f64::from(viewport[1])
                || self.binding.viewport.dpr != dpr
                || !self
                    .target
                    .supervisor
                    .documents()?
                    .iter()
                    .any(|doc| doc.main && doc.target == self.binding.target)
                || !self.binding.root_frame
            {
                return Err(BrowserError::StaleElementRef);
            }
            let point = self
                .call(include_str!("canvas_hit.js"), &[json!(x), json!(y)], c)
                .await?;
            if point != true {
                return Err(BrowserError::UnstableOrObstructed);
            }
            let point = json!({"x":x, "y":y});
            self.mouse(&point, "mousePressed", 1, c).await?;
            if self.mouse(&point, "mouseReleased", 1, c).await.is_err() {
                return Err(BrowserError::Unknown);
            }
            return Ok(json!({"dispatched":true}));
        }
        if self.binding.canvas {
            return Err(BrowserError::UnsupportedCapability);
        }
        let p = self
            .geometry(matches!(action, Action::Upload(_)), c)
            .await?;
        if p["submit"] == true
            && matches!(action, Action::Click | Action::DoubleClick)
            && !approve_submit
        {
            return Err(BrowserError::OriginDenied);
        }
        match action {
            Action::CanvasClick { .. } => unreachable!(),
            Action::Upload(selection) => {
                self.current(c).await?;
                let (stage, path, receipt) = self.target.stage_upload(selection, c).await?;
                self.geometry(true, c).await?;
                self.input(
                    Method::SetFiles,
                    json!({"objectId":self.object, "files":[path]}),
                    c,
                )
                .await?;
                let _ = stage.keep();
                return Ok(receipt);
            }
            Action::Hover => self.mouse(&p, "mouseMoved", 0, c).await?,
            Action::Click | Action::DoubleClick | Action::Check(_) => {
                if let Action::Check(want) = action
                    && p["checked"] == want
                {
                    self.current(c).await?;
                    return Ok(json!({"checked":want}));
                }
                let times = if matches!(action, Action::DoubleClick) {
                    2
                } else {
                    1
                };
                for count in 1..=times {
                    self.mouse(&p, "mousePressed", count, c).await?;
                    if self.mouse(&p, "mouseReleased", count, c).await.is_err() {
                        return Err(BrowserError::Unknown);
                    }
                }
            }
            Action::Type(text) => {
                if text.len() > 8192 {
                    return Err(BrowserError::Protocol);
                }
                self.current(c).await?;
                let focus = self.call(
                    "function(){if(!this.isConnected || !this.matches('textarea,input:not([type]),input[type=text],input[type=search],[contenteditable=true]')) return false;this.focus({preventScroll:true});return this.getRootNode().activeElement===this;}",
                    &[], c
                ).await?;
                if focus != true {
                    return Err(BrowserError::StaleElementRef);
                }
                self.input(Method::InsertText, json!({"text":text}), c)
                    .await?;
            }
            Action::Key(key) => {
                let (_, last) = key_chord(key)?;
                if last == "Enter" && p["form"] == true && !approve_submit {
                    return Err(BrowserError::OriginDenied);
                }
                self.current(c).await?;
                let focused = self.call(
                    "function(){return this.isConnected && this.getRootNode().activeElement===this;}",
                    &[], c
                ).await?;
                if focused != true {
                    return Err(BrowserError::StaleElementRef);
                }
                self.chord(key, c).await?;
            }
            Action::Drag { destination } => {
                let second = self
                    .target
                    .node(
                        ActionTarget {
                            handle: destination,
                            revision: self.binding.snapshot_rev,
                            grant_generation: self.binding.grant_generation,
                        },
                        c,
                    )
                    .await?;
                let run = async {
                    if second.binding.frame_id != self.binding.frame_id || second.binding.target != self.binding.target {
                        return Err(BrowserError::UnsupportedCapability);
                    }
                    let to = second.geometry(false, c).await?;
                    let from = self.geometry(false, c).await?;
                    second.current(c).await?;
                    self.mouse(&from, "mouseMoved", 0, c).await?;
                    self.mouse(&from, "mousePressed", 1, c).await?;
                    let moved = self.input(
                        Method::Mouse,
                        json!({"type":"mouseMoved","x":to["x"],"y":to["y"],"button":"left","buttons":1}),
                        c,
                    ).await;
                    if moved.is_err() || self.mouse(&to, "mouseReleased", 1, c).await.is_err() {
                        return Err(BrowserError::Unknown);
                    }
                    Ok(())
                }.await;
                second.release(c).await;
                run?;
            }
            Action::Select(option) => {
                self.current(c).await?;
                let selected = self.call(
                    "function(value){if(!this.isConnected || !(this instanceof HTMLSelectElement) || this.disabled || !Array.from(this.options).some(o=>o.value===value && !o.disabled))return false;this.value=value;this.dispatchEvent(new Event('input',{bubbles:true}));this.dispatchEvent(new Event('change',{bubbles:true}));return true;}",
                    &[json!(option)], c
                ).await?;
                if selected != true {
                    return Err(BrowserError::UnstableOrObstructed);
                }
            }
            Action::Scroll { x, y } => {
                self.current(c).await?;
                return self.call(
                    "function(x,y){const before=[this.scrollLeft,this.scrollTop];this.scrollBy({left:x,top:y,behavior:'instant'});return {before,after:[this.scrollLeft,this.scrollTop]};}",
                    &[json!(x),json!(y)], c
                ).await;
            }
        }
        Ok(json!({"dispatched":true}))
    }
}
impl ManagedTarget {
    /// The final mouse release of a single semantic click can be suspended by Chromium.
    pub async fn click_with_receipt(
        &self,
        call: String,
        reference: ActionTarget<'_>,
        submit: bool,
        c: &CancellationToken,
    ) -> Result<Value> {
        crate::transport::FINAL_CLICK_CALL
            .scope(call, self.act(reference, Action::Click, submit, c))
            .await
    }

    pub async fn act(
        &self,
        reference: ActionTarget<'_>,
        action: Action<'_>,
        approve_submit: bool,
        c: &CancellationToken,
    ) -> Result<Value> {
        let node = self.node(reference, c).await?;
        let result = node.perform(action, approve_submit, c).await;
        if result == Err(BrowserError::Unknown) {
            self.retire_uncertain_input().await;
        }
        node.release(c).await;
        result
    }
    async fn node(&self, reference: ActionTarget<'_>, c: &CancellationToken) -> Result<Node<'_>> {
        let (binding, context) = self
            .resolve(
                reference.handle,
                reference.revision,
                reference.grant_generation,
                c,
            )
            .await?;
        let object = command(
            &self.transport,
            &binding.target,
            Method::Resolve,
            json!({"backendNodeId":binding.backend,"executionContextId":context}),
            c,
        )
        .await
        .map_err(|e| {
            if e == BrowserError::Protocol {
                BrowserError::StaleElementRef
            } else {
                e
            }
        })?;
        let object = object["object"]["objectId"]
            .as_str()
            .ok_or(BrowserError::StaleElementRef)?
            .to_owned();
        Ok(Node {
            target: self,
            binding,
            object,
        })
    }
    pub async fn scroll_viewport(&self, x: i32, y: i32, c: &CancellationToken) -> Result<Value> {
        let frames = self.frames(c).await?;
        let frame = frames.first().ok_or(BrowserError::Disconnected)?;
        self.proxy.check_request(&frame.url, "GET").await?;
        let context = crate::observation::world(self, &frame.target, &frame.id, c).await?;
        let run = command(&self.transport, &frame.target, Method::CallOn, json!({
            "executionContextId":context, "returnByValue":true, "arguments":[{"value":x},{"value":y}],
            "functionDeclaration":"function(x,y){const before=[scrollX,scrollY];scrollBy({left:x,top:y,behavior:'instant'});return {before,after:[scrollX,scrollY]};}"
        }), c).await?;
        let v = run["result"]["value"].clone();
        if v["before"].is_array() && v["after"].is_array() {
            Ok(v)
        } else {
            Err(BrowserError::Unknown)
        }
    }
}
