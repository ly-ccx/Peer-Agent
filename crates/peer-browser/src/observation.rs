//! Bind AX references to one committed frame, snapshot, viewport, owner and grant generation.
use crate::{
    BrowserError, CancellationToken,
    managed::{ManagedTarget, Owner},
    supervisor::command,
    transport::{CdpTarget, Method},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

type Result<T> = std::result::Result<T, BrowserError>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    BrowserCdp,
    OsAccessibility,
}
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
    pub dpr: f64,
    pub zoom: f64,
}
#[derive(Clone)]
pub(crate) struct RefBinding {
    pub surface_kind: SurfaceKind,
    pub target: CdpTarget,
    pub frame_id: String,
    pub backend: i64,
    pub document_epoch: u64,
    pub snapshot_rev: u64,
    pub viewport: Viewport,
    pub owner: Owner,
    pub profile_id: String,
    pub grant_generation: u64,
    pub connection_generation: u64,
    pub url: String,
    pub root_frame: bool,
    pub canvas: bool,
}
/// An ordinal such as @e1 only has meaning with its snapshot revision. Give
/// concurrent targets distinct revisions, including the first snapshot of each.
fn next_revision() -> Result<u64> {
    static NEXT: OnceLock<Result<AtomicU64>> = OnceLock::new();
    let next = NEXT
        .get_or_init(|| {
            let mut bytes = [0; 8];
            getrandom::fill(&mut bytes).map_err(|_| BrowserError::BrowserUnavailable)?;
            Ok(AtomicU64::new(
                (u64::from_le_bytes(bytes) & ((1 << 52) - 1)) + 1,
            ))
        })
        .as_ref()
        .map_err(|e| *e)?;
    take_revision(next)
}

fn take_revision(next: &AtomicU64) -> Result<u64> {
    let mut revision = next.load(Ordering::Relaxed);
    while revision < (1 << 53) - 1 {
        match next.compare_exchange_weak(
            revision,
            revision + 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(taken) => return Ok(taken),
            Err(current) => revision = current,
        }
    }
    Err(BrowserError::BrowserUnavailable)
}

#[derive(Default)]
struct Snapshot {
    capture: Option<String>,
    revision: u64,
    bindings: BTreeMap<String, RefBinding>,
}
#[derive(Default)]
pub struct AxSnapshotEngine {
    current: Mutex<Snapshot>,
}

/// Region coordinates refer to the selected frame's CSS viewport.
#[derive(Default, Deserialize)]
pub struct ObservationFocus<'a> {
    pub frame: Option<&'a str>,
    pub selector: Option<&'a str>,
    pub region: Option<[f64; 4]>,
    #[serde(default)]
    pub offset: usize,
    pub limit: Option<usize>,
    #[serde(default)]
    pub screenshot: bool,
}
impl ObservationFocus<'_> {
    pub fn valid(&self) -> bool {
        self.selector
            .is_none_or(|s| !s.is_empty() && s.len() <= 1024)
            && self.limit.is_none_or(|n| (1..=4096).contains(&n))
            && self.offset <= 1_048_576
            && self.region.is_none_or(|[x, y, w, h]| {
                [x, y, w, h, x + w, y + h].into_iter().all(f64::is_finite) && w > 0. && h > 0.
            })
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Observation {
    pub source: &'static str,
    pub untrusted: bool,
    pub document_epoch: u64,
    pub snapshot_rev: u64,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_dialog: Option<crate::supervisor::DialogNotice>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    #[serde(skip)]
    pub archive: Option<String>,
}

#[derive(Clone)]
pub(crate) struct Frame {
    pub target: CdpTarget,
    pub id: String,
    pub parent: Option<String>,
    pub url: String,
    pub root_frame: bool,
}
fn frame_tree(
    tree: &Value,
    target: &CdpTarget,
    root_frame: bool,
    out: &mut Vec<Frame>,
) -> Result<()> {
    let mut pending = vec![(tree, root_frame)];
    while let Some((tree, root)) = pending.pop() {
        let frame = &tree["frame"];
        out.push(Frame {
            target: target.clone(),
            id: frame["id"].as_str().ok_or(BrowserError::Protocol)?.into(),
            parent: frame["parentId"].as_str().map(str::to_owned),
            url: frame["url"].as_str().unwrap_or("").into(),
            root_frame: root,
        });
        if out.len() > 256 {
            return Err(BrowserError::Protocol);
        }
        pending.extend(
            tree["childFrames"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .map(|v| (v, false)),
        );
    }
    Ok(())
}

pub(crate) async fn world(
    t: &ManagedTarget,
    target: &CdpTarget,
    frame: &str,
    c: &CancellationToken,
) -> Result<i64> {
    command(
        &t.transport,
        target,
        Method::IsolatedWorld,
        json!({"frameId":frame,"worldName":"peer-browser-observe"}),
        c,
    )
    .await?["executionContextId"]
        .as_i64()
        .ok_or(BrowserError::StaleElementRef)
}
pub(crate) async fn viewport(
    t: &ManagedTarget,
    target: &CdpTarget,
    context: i64,
    c: &CancellationToken,
) -> Result<Viewport> {
    let metric=command(&t.transport,target,Method::Evaluate,json!({"contextId":context,"returnByValue":true,
        "expression":"({width:innerWidth,height:innerHeight,dpr:devicePixelRatio,zoom:visualViewport.scale * (parseFloat(getComputedStyle(document.documentElement).zoom) || 1)})"}),c).await?;
    decode_viewport(&metric["result"]["value"])
}
fn decode_viewport(value: &Value) -> Result<Viewport> {
    let v: Viewport = serde_json::from_value(value.clone()).map_err(|_| BrowserError::Protocol)?;
    if [v.width, v.height, v.dpr, v.zoom]
        .into_iter()
        .all(|n| n.is_finite() && n > 0.0)
    {
        Ok(v)
    } else {
        Err(BrowserError::Protocol)
    }
}

fn controlled_text(value: &str) -> String {
    if value.len() > 8192 {
        return "[REDACTED]".into();
    }
    let lower = value.to_ascii_lowercase();
    let sensitive_url = lower.match_indices("http").any(|(i, _)| {
        let candidate = &value[i..];
        let token = candidate
            .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .next()
            .unwrap_or("");
        url::Url::parse(token).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https")
                && (u.query().is_some()
                    || u.fragment().is_some()
                    || !u.username().is_empty()
                    || u.password().is_some())
        })
    });
    if sensitive_url
        || peer_store::memory_markdown::credential_kind(value).is_some()
        || [
            "cookie",
            "authorization",
            "bearer ",
            "token=",
            "code=",
            "secret=",
            "key=",
            "session=",
            "auth=",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return "[REDACTED]".into();
    }
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect()
}
pub(crate) fn string_at<'a>(pool: &'a Value, ix: &Value) -> Option<&'a str> {
    pool.get(ix.as_u64()? as usize)?.as_str()
}
pub(crate) struct Layout {
    pub(crate) mask: Option<[f64; 4]>,
    canvas: bool,
    secret: bool,
    hidden: bool,
    visible: bool,
}
pub(crate) fn index_layout(
    doc: &Value,
    strings: &Value,
    v: Viewport,
) -> Result<HashMap<i64, Layout>> {
    focused_layout(doc, strings, v, None, None)
}

fn focused_layout(
    doc: &Value,
    strings: &Value,
    v: Viewport,
    region: Option<[f64; 4]>,
    selector_root: Option<i64>,
) -> Result<HashMap<i64, Layout>> {
    let nodes = &doc["nodes"];
    let layout = &doc["layout"];
    let ids = layout["nodeIndex"]
        .as_array()
        .ok_or(BrowserError::Protocol)?;
    let dom_width = doc["contentWidth"].as_f64().ok_or(BrowserError::Protocol)?;
    // DOMSnapshot units can be physical pixels. Calibrate against the same document's CSS content width.
    let scale = doc["_cssContentWidth"]
        .as_f64()
        .filter(|n| *n > 0.)
        .map(|w| dom_width / w)
        .ok_or(BrowserError::Protocol)?;
    if !(0.1..=16.).contains(&scale) {
        return Err(BrowserError::Protocol);
    }
    let sx = doc["_cssScrollX"].as_f64().unwrap_or_default();
    let sy = doc["_cssScrollY"].as_f64().unwrap_or_default();
    let node_ids = nodes["backendNodeId"]
        .as_array()
        .ok_or(BrowserError::Protocol)?;
    let mut layout_by_index = vec![None; node_ids.len()];
    for (j, index) in ids.iter().enumerate() {
        let i = index.as_u64().ok_or(BrowserError::Protocol)? as usize;
        *layout_by_index.get_mut(i).ok_or(BrowserError::Protocol)? = Some(j);
    }
    let mut viewport_clip = [sx, sy, sx + v.width, sy + v.height];
    if let Some([x, y, w, h]) = region {
        viewport_clip = [
            sx + x.max(0.),
            sy + y.max(0.),
            sx + (x + w).min(v.width),
            sy + (y + h).min(v.height),
        ];
    }
    let mut included = Vec::with_capacity(if selector_root.is_some() {
        node_ids.len()
    } else {
        0
    });
    let mut clips = Vec::with_capacity(node_ids.len());
    let mut result = HashMap::new();
    for (i, backend) in node_ids.iter().enumerate() {
        let parent = nodes["parentIndex"][i]
            .as_i64()
            .and_then(|p| usize::try_from(p).ok());
        let clip = match parent {
            None => viewport_clip,
            Some(parent) => *clips.get(parent).ok_or(BrowserError::Protocol)?,
        };
        if let Some(root) = selector_root {
            let inside = backend.as_i64() == Some(root) || parent.is_some_and(|p| included[p]);
            included.push(inside);
        }
        let Some(j) = layout_by_index[i] else {
            clips.push(clip);
            continue;
        };
        let id = backend.as_i64().ok_or(BrowserError::Protocol)?;
        let mut secret = false;
        let mut hidden = false;
        if let Some(attrs) = nodes["attributes"][i].as_array() {
            let (pairs, remainder) = attrs.as_chunks::<2>();
            if !remainder.is_empty() {
                return Err(BrowserError::Protocol);
            }
            for pair in pairs {
                let name = string_at(strings, &pair[0]).unwrap_or("");
                let val = string_at(strings, &pair[1])
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if name == "type" {
                    secret |= val == "password";
                    hidden |= val == "hidden";
                }
                if matches!(name, "name" | "id" | "autocomplete") {
                    secret |= val.contains("password")
                        || val.starts_with("cc-")
                        || val.contains("creditcard")
                        || val.contains("cvv");
                }
            }
        }
        let b = layout["bounds"][j]
            .as_array()
            .ok_or(BrowserError::Protocol)?;
        let b: Vec<_> = b
            .iter()
            .filter_map(Value::as_f64)
            .map(|n| n / scale)
            .collect();
        let [x, y, w, h] = b.as_slice() else {
            return Err(BrowserError::Protocol);
        };
        let visible = clip[0] < clip[2]
            && clip[1] < clip[3]
            && *w > 0.
            && *h > 0.
            && x + w > clip[0]
            && y + h > clip[1]
            && *x < clip[2]
            && *y < clip[3];
        let mut child_clip = clip;
        for (axis, start, end) in [(0, *x, x + w), (1, *y, y + h)] {
            if matches!(
                string_at(strings, &layout["styles"][j][axis]),
                Some("auto" | "hidden" | "clip" | "scroll")
            ) {
                child_clip[axis] = child_clip[axis].max(start);
                child_clip[axis + 2] = child_clip[axis + 2].min(end);
            }
        }
        clips.push(child_clip);
        if selector_root.is_some() && !included[i] {
            continue;
        }
        result.insert(
            id,
            Layout {
                // Mask the full child surface. Its compositor and CSS coordinate space
                // may differ, even for a same-process descendant.
                mask: (secret
                    || matches!(
                        string_at(strings, &nodes["nodeName"][i]),
                        Some("IFRAME" | "FRAME" | "OBJECT" | "EMBED" | "FENCEDFRAME")
                    ))
                .then_some([x - sx, y - sy, x + w - sx, y + h - sy]),
                canvas: string_at(strings, &nodes["nodeName"][i]) == Some("CANVAS"),
                secret,
                hidden,
                visible,
            },
        );
    }
    Ok(result)
}
impl ManagedTarget {
    pub fn profile_id(&self) -> &str {
        self.proxy.profile()
    }
    pub(crate) async fn frames(&self, c: &CancellationToken) -> Result<Vec<Frame>> {
        let mut docs = self.supervisor.documents()?;
        docs.sort_by_key(|d| !d.main);
        let mut frames = Vec::new();
        for doc in docs {
            // An OOPIF can commit before Page.enable delivers its first navigation.
            // Discover committed frame metadata even if the attachment had an empty URL.
            // AX and input still require admission for the frame tree's committed URL.
            let tree = command(
                &self.transport,
                &doc.target,
                Method::FrameTree,
                json!({}),
                c,
            )
            .await?;
            frame_tree(&tree["frameTree"], &doc.target, true, &mut frames)?;
        }
        // Child sessions carry their own CSS coordinate system. Prefer that route on duplicate frame IDs.
        let mut unique = BTreeMap::new();
        for mut frame in frames {
            if let Some(prior) = unique.insert(frame.id.clone(), frame.clone())
                && frame.parent.is_none()
            {
                frame.parent = prior.parent;
                unique.insert(frame.id.clone(), frame);
            }
        }
        let mut frames: Vec<_> = unique.into_values().collect();
        let mut ordered = Vec::new();
        while !frames.is_empty() {
            let i = frames
                .iter()
                .position(|f| {
                    f.parent
                        .as_ref()
                        .is_none_or(|p| !frames.iter().any(|f| &f.id == p))
                })
                .ok_or(BrowserError::Protocol)?;
            ordered.push(frames.remove(i));
        }
        Ok(ordered)
    }
    pub async fn observe(
        &self,
        grant_generation: u64,
        focus: Option<&str>,
        c: &CancellationToken,
    ) -> Result<Observation> {
        self.observe_focused(
            grant_generation,
            ObservationFocus {
                frame: focus,
                ..Default::default()
            },
            c,
        )
        .await
    }

    pub async fn observe_focused(
        &self,
        grant_generation: u64,
        focus: ObservationFocus<'_>,
        c: &CancellationToken,
    ) -> Result<Observation> {
        if !focus.valid() {
            return Err(BrowserError::Protocol);
        }
        let epoch = self.supervisor.document_epoch()?;
        let revision = {
            let mut s = self.snapshots.current.lock().expect("snapshots");
            s.revision = next_revision()?;
            s.bindings.clear();
            s.capture = None;
            s.revision
        };
        if let Some(dialog) = self.supervisor.pending_dialog().await? {
            return Ok(Observation {
                source: "external_webpage",
                untrusted: true,
                document_epoch: epoch,
                snapshot_rev: revision,
                text: format!("Native {} awaiting a decision.", dialog.kind),
                pending_dialog: Some(dialog),
                truncated: false,
                next_offset: None,
                archive: None,
            });
        }
        let frames = self.frames(c).await?;
        let mut text = String::new();
        let mut archive = String::new();
        let mut bindings = BTreeMap::new();
        let mut ordinal = 0usize;
        let mut displayed = 0;
        let mut next_offset = None;
        for (i, frame) in frames.iter().enumerate() {
            let tag = format!("f{i}");
            if focus.frame.is_some_and(|f| f != tag)
                || self.proxy.check_request(&frame.url, "GET").await.is_err()
            {
                continue;
            }
            let context = world(self, &frame.target, &frame.id, c).await?;
            let selector_root = if let Some(selector) = focus.selector {
                let selected = command(&self.transport, &frame.target, Method::CallOn,
                    json!({"executionContextId":context,"functionDeclaration":"function(s){const a=document.querySelectorAll(s);if(a.length>1) throw new Error();return a[0]||null}","arguments":[{"value":selector}]}),c).await?;
                if selected.get("exceptionDetails").is_some() {
                    return Err(BrowserError::Protocol);
                }
                let Some(object) = selected["result"]["objectId"].as_str() else {
                    continue;
                };
                let described = command(
                    &self.transport,
                    &frame.target,
                    Method::DescribeNode,
                    json!({"objectId":object,"depth":0}),
                    c,
                )
                .await;
                command(
                    &self.transport,
                    &frame.target,
                    Method::Release,
                    json!({"objectId":object}),
                    c,
                )
                .await?;
                Some(
                    described?["node"]["backendNodeId"]
                        .as_i64()
                        .ok_or(BrowserError::StaleElementRef)?,
                )
            } else {
                None
            };
            let (metrics, ax, mut dom) = tokio::try_join!(
                command(
                    &self.transport,
                    &frame.target,
                    Method::Evaluate,
                    json!({"contextId":context,"returnByValue":true,"expression":"({width:innerWidth,height:innerHeight,dpr:devicePixelRatio,zoom:visualViewport.scale * (parseFloat(getComputedStyle(document.documentElement).zoom) || 1),contentWidth:document.documentElement.scrollWidth,x:scrollX,y:scrollY})"}),
                    c
                ),
                command(
                    &self.transport,
                    &frame.target,
                    Method::AxTree,
                    json!({"frameId":frame.id}),
                    c
                ),
                command(
                    &self.transport,
                    &frame.target,
                    Method::Snapshot,
                    json!({"computedStyles":["overflow-x","overflow-y"]}),
                    c
                )
            )?;
            let position = &metrics["result"]["value"];
            let metric = decode_viewport(position)?;
            let strings = dom["strings"].take();
            let doc = dom["documents"]
                .as_array_mut()
                .ok_or(BrowserError::Protocol)?
                .iter_mut()
                .find(|d| string_at(&strings, &d["frameId"]) == Some(&frame.id))
                .ok_or(BrowserError::StaleElementRef)?;
            doc["_cssContentWidth"] = position["contentWidth"].clone();
            doc["_cssScrollX"] = position["x"].clone();
            doc["_cssScrollY"] = position["y"].clone();
            let layout = focused_layout(doc, &strings, metric, focus.region, selector_root)?;
            let nodes = ax["nodes"].as_array().ok_or(BrowserError::Protocol)?;
            // Purely painted canvases can have no AX node. On an explicit visual
            // observation bind the exact visible DOM canvas to a coordinate-only ref.
            let represented_canvas: std::collections::HashSet<_> = nodes
                .iter()
                .filter(|node| node["ignored"] != true && node["role"]["value"] == "Canvas")
                .filter_map(|node| node["backendDOMNodeId"].as_i64())
                .collect();
            let painted: Vec<_> = if focus.screenshot {
                doc["nodes"]["backendNodeId"]
                    .as_array()
                    .ok_or(BrowserError::Protocol)?
                    .iter()
                    .filter_map(Value::as_i64)
                    .filter(|id| {
                        layout
                            .get(id)
                            .is_some_and(|entry| entry.canvas && entry.visible)
                            && !represented_canvas.contains(id)
                    })
                    .map(|id| json!({"backendDOMNodeId":id,"role":{"value":"Canvas"}}))
                    .collect()
            } else {
                Vec::new()
            };
            let mut represented_text = std::collections::HashSet::new();
            for node in nodes.iter().chain(&painted) {
                if node["ignored"] == true {
                    continue;
                }
                let Some((id, layout)) = node["backendDOMNodeId"]
                    .as_i64()
                    .and_then(|id| layout.get(&id).map(|l| (id, l)))
                else {
                    continue;
                };
                if !layout.visible || layout.hidden {
                    continue;
                }
                let role = node["role"]["value"].as_str().unwrap_or("");
                let control = matches!(
                    role,
                    "Canvas"
                        | "button"
                        | "checkbox"
                        | "radio"
                        | "textbox"
                        | "searchbox"
                        | "combobox"
                        | "link"
                        | "slider"
                        | "menuitem"
                        | "tab"
                        | "option"
                        | "listbox"
                        | "switch"
                        | "spinbutton"
                );
                if !control
                    && !matches!(
                        role,
                        "heading"
                            | "row"
                            | "cell"
                            | "columnheader"
                            | "StaticText"
                            | "LabelText"
                            | "alert"
                    )
                {
                    continue;
                }
                let raw_name = node["name"]["value"].as_str().unwrap_or("");
                if role == "StaticText"
                    && node["nodeId"]
                        .as_str()
                        .is_some_and(|id| represented_text.contains(&(id, raw_name)))
                {
                    continue;
                }
                if role != "StaticText" && !raw_name.is_empty() {
                    for child in node["childIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        represented_text.insert((child, raw_name));
                    }
                }
                let name = if layout.secret {
                    String::new()
                } else {
                    controlled_text(raw_name)
                };
                let sensitive = layout.secret;
                let mut line = format!("[{tag}] {role} {}", json!(name));
                if sensitive {
                    line.push_str(" [REDACTED_PASSWORD]");
                }
                for state in node["properties"].as_array().into_iter().flatten() {
                    if let Some(
                        key @ ("disabled" | "checked" | "expanded" | "focused" | "required"),
                    ) = state["name"].as_str()
                        && (state["value"]["value"] == true || state["value"]["value"] == "true")
                    {
                        line.push(' ');
                        line.push_str(key);
                    }
                }
                let on_page = ordinal >= focus.offset
                    && next_offset.is_none()
                    && focus.limit.is_none_or(|limit| displayed < limit)
                    && text.len() + line.len() + 32 < 9600;
                if ordinal >= focus.offset && !on_page {
                    next_offset.get_or_insert(ordinal);
                }
                ordinal += 1;
                if control && !sensitive && on_page {
                    let handle = format!("@e{}", bindings.len() + 1);
                    line.push(' ');
                    line.push_str(&handle);
                    bindings.insert(
                        handle,
                        RefBinding {
                            surface_kind: SurfaceKind::BrowserCdp,
                            target: frame.target.clone(),
                            frame_id: frame.id.clone(),
                            backend: id,
                            owner: self.proxy.owner().clone(),
                            grant_generation,
                            profile_id: self.profile_id().to_owned(),
                            connection_generation: self.transport.generation(),
                            snapshot_rev: revision,
                            document_epoch: epoch,
                            viewport: metric,
                            url: frame.url.clone(),
                            root_frame: frame.root_frame,
                            canvas: role == "Canvas",
                        },
                    );
                }
                line.push('\n');
                if archive.len() + line.len() > 1024 * 1024 {
                    return Err(BrowserError::Protocol);
                }
                archive.push_str(&line);
                if on_page {
                    displayed += 1;
                    text.push_str(&line);
                }
            }
        }
        if self.supervisor.document_epoch()? != epoch {
            return Err(BrowserError::StaleElementRef);
        }
        let mut s = self.snapshots.current.lock().expect("snapshots");
        if s.revision != revision {
            return Err(BrowserError::StaleElementRef);
        }
        s.bindings = bindings;
        let truncated = text.len() != archive.len();
        Ok(Observation {
            source: "external_webpage",
            untrusted: true,
            document_epoch: epoch,
            snapshot_rev: revision,
            text,
            pending_dialog: None,
            truncated,
            next_offset,
            archive: truncated.then_some(archive),
        })
    }
    pub fn bind_screenshot(&self, revision: u64, call: &str) -> Result<()> {
        let mut snapshot = self.snapshots.current.lock().expect("snapshots");
        if snapshot.revision != revision {
            return Err(BrowserError::StaleElementRef);
        }
        snapshot.capture = Some(call.into());
        Ok(())
    }
    pub(crate) fn check_screenshot(&self, revision: u64, call: &str) -> Result<()> {
        let snapshot = self.snapshots.current.lock().expect("snapshots");
        if snapshot.revision != revision || snapshot.capture.as_deref() != Some(call) {
            return Err(BrowserError::StaleElementRef);
        }
        Ok(())
    }
    pub(crate) async fn resolve(
        &self,
        handle: &str,
        rev: u64,
        grant: u64,
        c: &CancellationToken,
    ) -> Result<(RefBinding, i64)> {
        let binding = self
            .snapshots
            .current
            .lock()
            .expect("snapshots")
            .bindings
            .get(handle)
            .cloned()
            .ok_or(BrowserError::StaleElementRef)?;
        if binding.surface_kind != SurfaceKind::BrowserCdp
            || binding.snapshot_rev != rev
            || binding.document_epoch != self.supervisor.document_epoch()?
            || binding.connection_generation != self.transport.generation()
            || binding.owner != *self.proxy.owner()
            || binding.profile_id != self.profile_id()
            || binding.grant_generation != grant
        {
            return Err(BrowserError::StaleElementRef);
        }
        self.proxy.check_request(&binding.url, "GET").await?;
        let context = world(self, &binding.target, &binding.frame_id, c).await?;
        if binding.viewport != viewport(self, &binding.target, context, c).await? {
            return Err(BrowserError::StaleElementRef);
        }
        Ok((binding, context))
    }
}

#[cfg(test)]
mod tests {
    use super::{AtomicU64, BrowserError, controlled_text, take_revision};

    #[test]
    fn last_snapshot_revision_is_issued_once() {
        let last = (1 << 53) - 2;
        let next = AtomicU64::new(last);
        assert_eq!(take_revision(&next), Ok(last));
        assert_eq!(take_revision(&next), Err(BrowserError::BrowserUnavailable));
        assert_eq!(take_revision(&next), Err(BrowserError::BrowserUnavailable));
    }

    #[test]
    fn url_and_header_secrets_in_accessible_names_are_never_returned() {
        for value in [
            "Link https://example.test/path#fragment-canary",
            "Shown (HTTPS://example.test/receipt?nonce=xy)",
            "https://user:private@example.test/preview",
            "Cookie: sid=private",
            "Authorization: hidden",
        ] {
            assert_eq!(controlled_text(value), "[REDACTED]");
        }
        assert_eq!(controlled_text("Shipment 20"), "Shipment 20");
    }
}
