use super::*;
use crate::{LegacyAnchor, LegacySource, LogicalSnapshotV2};

pub(super) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS logical_snapshots(
 host_id TEXT,workspace_id TEXT,logical_id TEXT,generation INTEGER NOT NULL,seq INTEGER NOT NULL,body BLOB NOT NULL,
 PRIMARY KEY(host_id,workspace_id,logical_id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS logical_anchors(
 host_id TEXT,workspace_id TEXT,logical_id TEXT,source BLOB,target BLOB NOT NULL,legacy BLOB,
 PRIMARY KEY(host_id,workspace_id,logical_id,source)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS logical_source ON logical_anchors(host_id,source);
CREATE TABLE IF NOT EXISTS logical_operations(
 host_id TEXT,workspace_id TEXT,logical_id TEXT,operation_id TEXT,body BLOB NOT NULL,
 PRIMARY KEY(host_id,workspace_id,logical_id,operation_id)) WITHOUT ROWID;";

#[derive(Debug, PartialEq, Eq)]
pub struct ResolvedLinkV2 {
    pub workspace_id: String,
    pub logical_conversation_id: String,
    pub target: LegacyAnchor,
    pub cached: Option<D3Entity>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OfflineMutationV2 {
    pub operation_id: String,
    pub action_id: String,
    pub expected_version: u64,
    pub answers: Option<serde_json::Value>,
}

impl OfflineMutationV2 {
    pub fn decode_answers(bytes: &[u8]) -> Result<serde_json::Value> {
        peer_protocol::decode_operation_json(bytes, MAX_PROJECTION_BYTES)
            .map_err(|_| Error::Invalid)
    }

    fn from_body(bytes: &[u8]) -> Result<Self> {
        let value = Self::decode_answers(bytes)?;
        // Option permits an absent field on generic deserialization, but a V2
        // writer always emits the member, even when the answer is null.
        value.get("answers").ok_or(Error::Invalid)?;
        serde_json::from_value(value).map_err(|_| Error::Invalid)
    }
}

impl OfflineMirror {
    pub fn apply_logical_snapshot(&self, host: &str, s: &LogicalSnapshotV2) -> Result<()> {
        let w = &s.workspace_id;
        let p = &s.projection;
        let l = &p.logical_conversation_id;
        if ![host, w, l].into_iter().all(valid_id) || p.next_cursor.is_some() || p.reset_required {
            return Err(Error::Invalid);
        }
        let mut db = self.db.lock().map_err(|_| Error::Offline)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute("INSERT INTO logical_snapshots VALUES(?,?,?,?,?,?) ON CONFLICT(host_id,workspace_id,logical_id)
        DO UPDATE SET generation=excluded.generation,seq=excluded.seq,body=excluded.body
        WHERE (excluded.generation,excluded.seq)>(generation,seq)
        OR ((excluded.generation,excluded.seq)=(generation,seq) AND excluded.body=body)",params![host,w,l,p.generation,p.snapshot_seq,encode(s)?])?!=1{return Err(Error::Conflict)}
        let matters: Vec<_> = s
            .legacy_map
            .iter()
            .filter_map(|m| match &m.source {
                LegacySource::Matter { matter_id } => Some(matter_id),
                _ => None,
            })
            .collect();
        tx.execute("DELETE FROM logical_anchors WHERE host_id=? AND workspace_id=? AND logical_id=?
           AND json_extract(CAST(source AS TEXT),'$.kind')='matter'
           AND json_extract(CAST(source AS TEXT),'$.matterId') NOT IN (SELECT value FROM json_each(?))",
           params![host,w,l,serde_json::to_string(&matters).map_err(|_|Error::Invalid)?])?;
        for m in &s.legacy_map {
            let key = match &m.source {
                LegacySource::Message {
                    conversation_id,
                    message_id,
                } => format!("message/{conversation_id}/{message_id}"),
                LegacySource::Matter { matter_id } => format!("matter/{w}/{matter_id}"),
            };
            let legacy = cached::<D3Entity>(&tx, host, "d3", &key)?
                .filter(|entity| match (&m.source, entity) {
                    (
                        LegacySource::Message {
                            conversation_id,
                            message_id,
                        },
                        D3Entity::Message(x),
                    ) => {
                        x.message.bot_id == *w
                            && x.conversation_id == *conversation_id
                            && x.message.message_id == *message_id
                    }
                    (LegacySource::Matter { matter_id }, D3Entity::Matter(x)) => {
                        x.workspace_id == *w && x.matter_id == *matter_id
                    }
                    _ => false,
                })
                .map(|entity| encode(&entity))
                .transpose()?;
            if tx.execute("INSERT INTO logical_anchors VALUES(?,?,?,?,?,?) ON CONFLICT(host_id,workspace_id,logical_id,source)
            DO UPDATE SET legacy=COALESCE(excluded.legacy,legacy) WHERE target=excluded.target",
            params![host,w,l,bounded(&m.source)?,bounded(&m.target)?,legacy])?!=1{return Err(Error::Conflict)}
        }
        tx.commit()?;
        self.changed();
        Ok(())
    }

    pub fn logical_snapshot(
        &self,
        host: &str,
        w: &str,
        l: &str,
    ) -> Result<Option<LogicalSnapshotV2>> {
        let db = self.db.lock().map_err(|_| Error::Offline)?;
        let bytes=db.query_row("SELECT body FROM logical_snapshots WHERE host_id=? AND workspace_id=? AND logical_id=?",params![host,w,l],|r|r.get::<_,Vec<u8>>(0)).optional()?;
        drop(db);
        let Some(bytes) = bytes else { return Ok(None) };
        // Historical blobs can contain unknown actions or duplicate subject keys.
        // Never re-encode this view into storage or expose a cached command.
        let mut value: serde_json::Value = decode(&bytes)?;
        let page = value
            .get_mut("projection")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or(Error::Invalid)?;
        page.insert("actions".into(), serde_json::Value::Array(Vec::new()));
        let mut snapshot: LogicalSnapshotV2 =
            serde_json::from_value(value).map_err(|_| Error::Invalid)?;
        if snapshot.workspace_id != w || snapshot.projection.logical_conversation_id != l {
            return Err(Error::Conflict);
        }
        snapshot.projection.discard_actions();
        Ok(Some(snapshot))
    }

    pub fn resolve_link(
        &self,
        host: &str,
        source: &LegacySource,
    ) -> Result<Option<ResolvedLinkV2>> {
        let db = self.db.lock().map_err(|_| Error::Offline)?;
        let mut q=db.prepare("SELECT workspace_id,logical_id,target,legacy FROM logical_anchors WHERE host_id=? AND source=? LIMIT 2")?;
        let mut rows = q.query(params![host, bounded(source)?])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let link = ResolvedLinkV2 {
            workspace_id: row.get(0)?,
            logical_conversation_id: row.get(1)?,
            target: decode(&row.get::<_, Vec<u8>>(2)?)?,
            cached: row
                .get::<_, Option<Vec<u8>>>(3)?
                .map(|b| decode(&b))
                .transpose()?,
        };
        if rows.next()?.is_some() {
            return Err(Error::Conflict);
        }
        Ok(Some(link))
    }

    /// Local admission only. A duplicate never authorizes a second send.
    pub fn enqueue_logical(
        &self,
        host: &str,
        w: &str,
        l: &str,
        m: &OfflineMutationV2,
    ) -> Result<bool> {
        if ![host, w, l, &m.operation_id].into_iter().all(valid_id)
            || m.action_id.trim().is_empty()
            || m.expected_version == 0
        {
            return Err(Error::Invalid);
        }
        let bytes = bounded(m)?;
        // V2 encodes both absent answers and Some(null) as null. Decode both
        // sides at that boundary, never coalesce missing nested members.
        let candidate = OfflineMutationV2::from_body(&bytes)?;
        let mut db = self.db.lock().map_err(|_| Error::Offline)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let added=tx.execute("INSERT INTO logical_operations SELECT host_id,workspace_id,logical_id,?,? FROM logical_snapshots WHERE host_id=? AND workspace_id=? AND logical_id=? ON CONFLICT DO NOTHING",params![m.operation_id,bytes,host,w,l])?==1;
        if !added {
            let stored: Option<Vec<u8>> = tx.query_row(
                "SELECT body FROM logical_operations WHERE host_id=? AND workspace_id=? AND logical_id=? AND operation_id=?
                 AND typeof(body)='blob' AND length(body)<=?",
                params![host,w,l,m.operation_id,MAX_PROJECTION_BYTES], |r| r.get(0),
            ).optional()?;
            let original = stored
                .as_deref()
                .ok_or(Error::Conflict)
                .and_then(|body| OfflineMutationV2::from_body(body).map_err(|_| Error::Conflict))?;
            if original.operation_id != m.operation_id || original != candidate {
                return Err(Error::Conflict);
            }
        }
        tx.commit()?;
        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConversationMessage, LegacyIdMapping, LogicalConversationProjectionV2, Message};
    #[test]
    fn logical_operation_replay_checks_the_entire_body_without_rewriting() {
        use serde_json::json;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mirror.sqlite");
        let db = OfflineMirror::open(&path).unwrap();
        db.db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO logical_snapshots VALUES('h','w','l',1,1,x'01')",
                [],
            )
            .unwrap();
        let m = OfflineMutationV2 {
            operation_id: "o".into(),
            action_id: "act".into(),
            expected_version: u64::MAX,
            answers: Some(json!({"n": {"x":1,"y":null}, "a":[{"k":2,"j":3},4]})),
        };
        let body = bounded(&m).unwrap();
        assert!(db.enqueue_logical("h", "w", "l", &m).unwrap());
        drop(db);
        let db = OfflineMirror::open(&path).unwrap();
        let submit = |m: &OfflineMutationV2| db.enqueue_logical("h", "w", "l", m);
        let answers = |v| OfflineMutationV2 {
            answers: Some(v),
            ..m.clone()
        };
        for v in [
            m.answers.clone().unwrap(),
            json!({"a":[{"k":2,"j":3},4],"n":{"x":1,"y":null}}),
            json!({"n":{"y":null,"x":1},"a":[{"k":2,"j":3},4]}),
            json!({"n":{"x":1,"y":null},"a":[{"j":3,"k":2},4]}),
        ] {
            assert!(!submit(&answers(v)).unwrap());
        }
        for other in [
            answers(json!({"n":{"x":1},"a":[{"k":2,"j":3},4]})),
            answers(json!({"n":{"x":1.0,"y":null},"a":[{"k":2,"j":3},4]})),
            answers(json!({"n":{"x":1,"y":null},"a":[4,{"k":2,"j":3}]})),
            answers(json!({"n":{"x":1,"y":null},"a":[{"k":2,"j":7},4]})),
            OfflineMutationV2 {
                action_id: "other".into(),
                ..m.clone()
            },
            OfflineMutationV2 {
                expected_version: u64::MAX - 1,
                ..m.clone()
            },
        ] {
            assert!(matches!(submit(&other), Err(Error::Conflict)));
        }
        assert!(matches!(
            db.enqueue_logical("other", "w", "l", &m),
            Err(Error::Conflict)
        ));
        let read = || {
            db.db
                .lock()
                .unwrap()
                .query_row("SELECT count(*),body FROM logical_operations", [], |r| {
                    Ok((r.get::<_, usize>(0)?, r.get::<_, Vec<u8>>(1)?))
                })
                .unwrap()
        };
        assert_eq!(read(), (1, body.clone()));
        let empty = OfflineMutationV2 {
            answers: None,
            ..m.clone()
        };
        let mut missing = serde_json::to_value(&empty).unwrap();
        missing.as_object_mut().unwrap().remove("answers");
        db.db
            .lock()
            .unwrap()
            .execute(
                "UPDATE logical_operations SET body=?",
                [bounded(&missing).unwrap()],
            )
            .unwrap();
        assert!(matches!(submit(&empty), Err(Error::Conflict)));
        let text = String::from_utf8(body).unwrap();
        for corrupt in [
            b"{".to_vec(),
            vec![0xff],
            vec![0; MAX_PROJECTION_BYTES + 1],
            text.replace("\"o\"", "\"x\"").into_bytes(),
            text.replacen('{', "{\"version\":3,", 1).into_bytes(),
            text.replace("\"x\":1", r#""x":9,"\u0078":1"#).into_bytes(),
        ] {
            db.db
                .lock()
                .unwrap()
                .execute("UPDATE logical_operations SET body=?", [&corrupt])
                .unwrap();
            assert!(matches!(submit(&m), Err(Error::Conflict)));
            assert_eq!(read(), (1, corrupt));
        }
    }

    #[test]
    fn cached_actions_are_read_only_even_when_mixed_with_malformed_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let db = OfflineMirror::open(tmp.path().join("cache.sqlite")).unwrap();
        let f: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../packages/protocol/fixtures/projection.json"
        ))
        .unwrap();
        let page = &f["response"];
        let mut stored = serde_json::json!({"workspaceId":"w","projection":page,"legacyMap":[]});
        let logical = page["logicalConversationId"].as_str().unwrap();
        let mut damaged = page["actions"][0].clone();
        damaged["subject"] = serde_json::json!("BAD_TARGET");
        stored["projection"]["actions"]
            .as_array_mut()
            .unwrap()
            .push(damaged);
        let raw = stored
            .to_string()
            .replace(
                r#""BAD_TARGET""#,
                r#"{"gateId":"a","g\u0061teId":"b","unknown":[{},null,["x"]]}"#,
            )
            .into_bytes();
        assert!(decode::<LogicalSnapshotV2>(&raw).is_err());
        db.db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO logical_snapshots VALUES('h','w',?,1,1,?)",
                params![logical, raw],
            )
            .unwrap();
        let visible = db
            .logical_snapshot("h", "w", logical)
            .unwrap()
            .unwrap()
            .projection;
        let mut expected: LogicalConversationProjectionV2 =
            serde_json::from_value(page.clone()).unwrap();
        expected.discard_actions();
        assert_eq!(visible, expected);
        assert!(!visible.items.is_empty() && visible.actions.is_empty());
        assert!(
            visible
                .items
                .iter()
                .all(|i| i.action_ids.is_empty() && i.presentation.actions.is_empty())
        );
        assert!(visible.attempts.iter().all(|a| a.action_ids.is_empty()));
        let unchanged: Vec<u8> = db
            .db
            .lock()
            .unwrap()
            .query_row("SELECT body FROM logical_snapshots", [], |r| r.get(0))
            .unwrap();
        assert_eq!(raw, unchanged);
    }

    #[test]
    fn e03_legacy_snapshot_links_replay_and_host_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("old.sqlite");
        let db = OfflineMirror::open(&path).unwrap();
        let source = |c: &str| LegacySource::Message {
            conversation_id: c.into(),
            message_id: "same".into(),
        };
        for (host, seq) in [("host-a", 3), ("host-b", 7)] {
            let msg = Message {
                bot_id: "w".into(),
                message_id: "same".into(),
                text: host.into(),
                author: "user".into(),
            };
            db.apply_d3_snapshot(host,D3Snapshot{event_seq:1,next_offset:None,entities:vec![D3Entity::Matter(serde_json::from_value(serde_json::json!({"workspaceId":"w","matterId":"m","title":host,"status":"active","revision":1,"blockers":[],"externalLinks":[]})).unwrap()),D3Entity::Message(ConversationMessage{conversation_id:"sibling".into(),created_at_ms:1,message:msg})]},1).unwrap();
            let before = db.snapshot(Some(host)).unwrap();
            let mut s = LogicalSnapshotV2 {
                workspace_id: "w".into(),
                projection: LogicalConversationProjectionV2 {
                    schema_version: peer_protocol::projection::VersionOne,
                    generation: 1,
                    snapshot_seq: seq,
                    logical_conversation_id: "L".into(),
                    segment_no: 1,
                    source_watermarks: Default::default(),
                    items: vec![],
                    actions: vec![],
                    attempts: vec![],
                    rail: vec![],
                    tombstones: vec![],
                    next_cursor: None,
                    reset_required: false,
                    archived_total: None,
                    has_more_archived: None,
                    next_archived_cursor: None,
                },
                legacy_map: vec![
                    LegacyIdMapping {
                        source: source("sibling"),
                        target: LegacyAnchor::Timeline {
                            seq,
                            anchor: host.into(),
                        },
                    },
                    LegacyIdMapping {
                        source: source("hidden"),
                        target: LegacyAnchor::Archive {
                            matter_id: "m".into(),
                        },
                    },
                    LegacyIdMapping {
                        source: LegacySource::Matter {
                            matter_id: "m".into(),
                        },
                        target: LegacyAnchor::Matter {
                            matter_id: "m".into(),
                        },
                    },
                ],
            };
            db.apply_logical_snapshot(host, &s).unwrap();
            assert_eq!(before, db.snapshot(Some(host)).unwrap());
            let mut collision = s.clone();
            collision.projection.segment_no += 1;
            assert!(matches!(
                db.apply_logical_snapshot(host, &collision),
                Err(Error::Conflict)
            ));
            s.projection.snapshot_seq -= 1;
            assert!(matches!(
                db.apply_logical_snapshot(host, &s),
                Err(Error::Conflict)
            ));
        }
        drop(db);
        let db = OfflineMirror::open(&path).unwrap();
        for (host, seq) in [("host-a", 3), ("host-b", 7)] {
            assert_eq!(
                db.logical_snapshot(host, "w", "L")
                    .unwrap()
                    .unwrap()
                    .projection
                    .snapshot_seq,
                seq
            );
            let link = db.resolve_link(host, &source("sibling")).unwrap().unwrap();
            assert_eq!(
                link.target,
                LegacyAnchor::Timeline {
                    seq,
                    anchor: host.into()
                }
            );
            assert!(matches!(link.cached,Some(D3Entity::Message(m)) if m.message.text==host));
            assert!(matches!(
                db.resolve_link(host, &source("hidden"))
                    .unwrap()
                    .unwrap()
                    .target,
                LegacyAnchor::Archive { .. }
            ));
            assert!(
                matches!(db.resolve_link(host,&LegacySource::Matter{matter_id:"m".into()}).unwrap().unwrap().cached,Some(D3Entity::Matter(m)) if m.title==host)
            );
            assert!(matches!(
                db.resolve_link(
                    host,
                    &LegacySource::Matter {
                        matter_id: "m".into()
                    }
                )
                .unwrap()
                .unwrap()
                .target,
                LegacyAnchor::Matter { .. }
            ));
            for id in ["decision_gate", "retry_attempt"] {
                let mut m = OfflineMutationV2 {
                    operation_id: id.into(),
                    action_id: id.into(),
                    expected_version: 1,
                    answers: (id == "decision_gate").then(|| serde_json::json!({"answer":host})),
                };
                assert!(db.enqueue_logical(host, "w", "L", &m).unwrap());
                assert!(
                    !OfflineMirror::open(&path)
                        .unwrap()
                        .enqueue_logical(host, "w", "L", &m)
                        .unwrap()
                );
                m.expected_version += 1;
                assert!(matches!(
                    db.enqueue_logical(host, "w", "L", &m),
                    Err(Error::Conflict)
                ));
            }
        }
        assert!(
            db.resolve_link("host-c", &source("sibling"))
                .unwrap()
                .is_none()
        );
    }
}
