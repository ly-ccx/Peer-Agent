//! Same synthetic owner, two processes. Only test locators and an observation
//! digest cross the process boundary. No host, registration or launch is rebuilt.
use super::*;
use peer_contract::{
    delivery_receipt::{FollowupKey, MatterFollowup},
    worker_delivery::{QueueListRequest, WorkerDeliveryTargetKind},
};
use peer_store::matter::{MATTER_DATABASE, MatterQuery};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

const C: &str = "  last question C\n";

pub(super) fn enqueue_c(s: &SessionSupervisor, db: &Connection, first: &MatterFollowup) {
    let mut q = first.clone();
    q.origin.key.operation_id = "followup-2".into();
    q.origin.input_instance = "draft-C".into();
    q.origin.matter_revision = current_revision(db, &q.origin.key.matter_id);
    q.text = C.into();
    q.attachments.clear();
    q.origin.content_sha256 = peer_protocol::delivery_receipt::followup_digest(C, &[]);
    let original = s.submit_matter_followup(&q).unwrap();
    assert_eq!(
        s.read_matter_followup(&q.origin.key).unwrap(),
        Some(original)
    );
    eprintln!("A running, ordered B and C submitted under separate numbers");
}

pub(super) fn interrupt_b(confirmed: bool) -> impl Drop {
    let calls = std::cell::Cell::new(0);
    peer_runtime::conversation_host::execution_fixture::install(move |phase, _, _, _| {
        if phase == "before_opening_ack" {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                if !confirmed {
                    return Err(CapabilityError("worker_delivery_unconfirmed"));
                }
                // The existing loss hook returns an error only after local_append.
                CUT.set(Cut::LostReply);
            }
        }
        Ok(())
    })
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Sample {
    home: PathBuf,
    ws: String,
    sid: String,
    cid: String,
    bot: String,
    plan: String,
    key: Option<FollowupKey>,
    confirmed: bool,
    pid: u32,
}

pub(super) fn capture(out: &Observe<'_>, confirmed: bool) {
    let s = out.supervisor;
    let plan = s.read_plan(&out.plan).unwrap();
    let o = &plan["delegationOrigin"];
    let sample = Sample {
        home: s.data_home.clone(),
        ws: o["workspaceId"].as_str().unwrap().into(),
        sid: o["sessionId"].as_str().unwrap().into(),
        cid: o["workerConversationId"].as_str().unwrap().into(),
        bot: o["workerRuntimeSelection"]["origin"]["bot"]
            .as_str()
            .unwrap()
            .into(),
        key: out.recorded.as_ref().map(|(req, _)| req.origin.key.clone()),
        plan: out.plan.clone(),
        confirmed,
        pid: std::process::id(),
    };
    let digest = sample.check(false);
    fs::write(
        std::env::temp_dir().join("observed.json"),
        serde_json::to_vec(&(sample, digest)).unwrap(),
    )
    .unwrap();
}

impl Sample {
    fn check(&self, cold: bool) -> String {
        let s = SessionSupervisor::new(&self.home, Some(4));
        let (ws, sid, cid) = (&self.ws, &self.sid, &self.cid);
        let matter = self.key.is_some();
        let (b, c, kind) = if matter {
            (
                "followup-1",
                "followup-2",
                WorkerDeliveryTargetKind::MatterRun,
            )
        } else {
            (
                "solo-B",
                "solo-C",
                WorkerDeliveryTargetKind::StandaloneWorker,
            )
        };
        assert!(s.followup_episode(sid, 0).is_none());
        let plan = s.read_plan(&self.plan).unwrap();
        let o = &plan["delegationOrigin"];
        eprintln!(
            "cold={cold} pid={} writer={} target={kind:?} sid={sid} cid={cid} phase={} confirmed={}",
            std::process::id(),
            self.pid,
            o["phase"],
            self.confirmed
        );
        assert_eq!(o["sessionId"], *sid);
        assert_eq!(o["workerConversationId"], *cid);
        assert_eq!(o["phase"], "running");
        assert!(o["terminalEvent"].is_null());
        let mut answers = Vec::new();
        for (seq, id) in [(1, b), (2, c)] {
            let (answer, decision) = if let Some(mut k) = self.key.clone() {
                k.operation_id = id.into();
                let a = s.read_matter_followup(&k).unwrap().unwrap();
                assert_eq!(a.origin.key, k);
                k.registration_id.push_str("-other");
                assert!(s.read_matter_followup(&k).is_err());
                (json!(a), a.decision)
            } else {
                let a = s.read_standalone_followup(ws, sid, id).unwrap().unwrap();
                assert!(s.read_standalone_followup(ws, "other", id).is_err());
                (json!(a), a)
            };
            assert!(
                matches!(&decision,peer_contract::delivery_receipt::FollowupDecision::QueuedForNextTurn{delivery_id,version,seq:n,..} if delivery_id==id && version=="1" && n==&seq.to_string())
            );
            eprintln!("{id} original {decision:?}");
            answers.push(answer);
        }
        let req = QueueListRequest {
            workspace_id: ws.clone(),
            target_kind: kind,
            target_id: sid.clone(),
        };
        let list = s.list_worker_queue(&req, Some(&self.bot));
        let origin =
            peer_runtime::manifest::RuntimeInstanceStore::new(&self.home).requires_worker_origin();
        if cold {
            assert_ne!(std::process::id(), self.pid);
            assert_eq!(
                origin.unwrap_err().code,
                "RUNTIME_INSTANCE_CONTINUITY_UNKNOWN"
            );
            let error = list.as_ref().unwrap_err();
            eprintln!("cold scoped list refused: {}", error.code);
            assert_eq!(error.code, "RUNTIME_INSTANCE_CONTINUITY_UNKNOWN");
        } else {
            assert!(origin.unwrap());
            eprintln!(
                "same process scoped list {:?}",
                list.as_ref().map(|q| q
                    .items
                    .iter()
                    .map(|i| (&i.queue_id, i.version))
                    .collect::<Vec<_>>())
            );
        }
        // Independent evidence from the original files. Never substituted for
        // the scoped queue response, a retry or a new admission.
        let db = Connection::open_with_flags(
            self.home.join(MATTER_DATABASE),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let (users, _) = s
            .conversations
            .fold_committed(cid, Vec::new, |v, row, _| {
                if row["role"] == "user" {
                    v.push(row)
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(users.len(), 2);
        let text = if matter {
            "  next question  \n"
        } else {
            "  original question  \n"
        };
        assert_eq!(users[1]["content"], text);
        assert_eq!(users[1]["attachments"], json!(ordered_images()));
        for (image, actual) in ordered_images()
            .iter()
            .zip(users[1]["attachments"].as_array().unwrap())
        {
            let item = serde_json::from_value(actual.clone()).unwrap();
            let bytes =
                crate::supervisor::peer_followup::verified_image(&self.home, ws, &item).unwrap();
            assert_eq!(bytes.len(), image.size_bytes as usize);
            assert_eq!(format!("{:x}", Sha256::digest(&bytes)), image.sha256);
        }
        let count = |principal: &str| {
            db.query_row("SELECT count(*) FROM control_operations WHERE scope=? AND principal=? AND state='committed'",[ws.as_str(),principal],|r|r.get::<_,usize>(0)).unwrap()
        };
        let claims = count(if matter {
            "worker-next"
        } else {
            "standalone-next"
        });
        let starts = if matter {
            let first = db
                .query_row(
                    "SELECT count(*) FROM dispatch_preparations
                 WHERE scope=? AND session_id=? AND epoch=0 AND state='committed'",
                    [ws, sid],
                    |r| r.get::<_, usize>(0),
                )
                .unwrap();
            assert_eq!(first, 1);
            count("worker-next-start") + first
        } else {
            count("standalone-start")
        };
        let receipts = count("worker-opening-local");
        assert_eq!(
            (
                claims,
                starts,
                count("worker-opening"),
                count("worker-opening-use"),
                receipts
            ),
            (1, 2, 2, 2, 1 + usize::from(self.confirmed))
        );
        assert_eq!(
            db.query_row(
                "SELECT (SELECT count(*) FROM worker_mailbox WHERE kind='settled')+
                    (SELECT count(*) FROM matter_results)",
                [],
                |r| r.get::<_, usize>(0)
            )
            .unwrap(),
            0
        );
        let issued = self.verify_receiver(&s, &db, b, &users[1]);
        let b_op = issued["operation"].as_str().unwrap();
        let read = |id| {
            peer_store::matter::v11::get_delivery_by_id(&db, id)
                .unwrap()
                .unwrap()
        };
        let values = [read(b), read(c)];
        let [front, tail] = &values;
        assert!(values.iter().all(|r| r.scope == *ws && r.target_id == *sid));
        assert_eq!((front.seq, tail.seq), (1, 2));
        assert_eq!(tail.delivery_status.as_str(), "queued");
        assert_eq!(tail.version, 1);
        assert_eq!(tail.body_text, C);
        assert_eq!(tail.attachments_json, "[]");
        assert!(tail.claim_owner.is_none() && tail.acked_turn_id.is_none());
        assert_eq!(front.body_text, text);
        assert_eq!(
            front.attachments_json,
            serde_json::to_string(&ordered_images()).unwrap()
        );
        if self.confirmed {
            assert_eq!(
                (front.delivery_status.as_str(), front.version),
                ("delivered", 3)
            );
            assert!(front.claim_owner.is_none());
            assert_eq!(
                front.acked_turn_id.as_deref(),
                issued["native"]["streamId"].as_str()
            );
        } else {
            assert_eq!(
                (front.delivery_status.as_str(), front.version),
                ("claimed", 2)
            );
            assert_eq!(front.claim_owner.as_deref(), Some(b_op));
            assert!(front.acked_turn_id.is_none());
        }
        eprintln!(
            "B operation={b_op} stream={} message={} no final result or mail",
            issued["native"]["streamId"], issued["message"]
        );
        let digest = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(answers, users, values, &issued)).unwrap())
        );
        eprintln!(
            "claims={claims} starts={starts} users=2 receipts={receipts} B={} C=queued/v1 images=a,b same originals {digest}",
            if self.confirmed {
                "delivered/v3"
            } else {
                "claimed/v2"
            }
        );
        if !cold {
            assert!(
                s.list_worker_queue(&req, Some("other-registration"))
                    .is_err()
            );
            let items = list.unwrap().items;
            if !self.confirmed {
                assert_eq!(items[0].status, "claimed");
                assert!(!items[0].can_steer_live);
                assert_eq!(items[0].full_text, text);
                assert_eq!(items[0].attachments.len(), 2);
                for (actual, expected) in items[0].attachments.iter().zip(ordered_images()) {
                    assert_eq!(actual.id, expected.id);
                    assert_eq!(actual.data_url.as_ref(), Some(&expected.data_url));
                }
            }
            let expected = if self.confirmed {
                vec![(c, 1)]
            } else {
                vec![(b, 2), (c, 1)]
            };
            assert_eq!(
                items
                    .iter()
                    .map(|i| (i.queue_id.as_str(), i.version))
                    .collect::<Vec<_>>(),
                expected
            );
        }
        digest
    }

    fn verify_receiver(
        &self,
        s: &SessionSupervisor,
        db: &Connection,
        b: &str,
        user: &Value,
    ) -> Value {
        let ws = &self.ws;
        let b_op: String = db
            .query_row(
                "SELECT operation_id FROM control_operations WHERE scope=?
             AND principal IN ('worker-next','standalone-next') AND receipt_json->>'delivery'=?",
                [ws.as_str(), b],
                |r| r.get(0),
            )
            .unwrap();
        let phase = |name: &str| -> Option<Value> {
            let raw: Option<String> = db
                .query_row(
                    "SELECT receipt_json FROM control_operations WHERE scope=? AND principal=?
                 AND operation_id=? AND state='committed'",
                    [ws.as_str(), name, &b_op],
                    |r| r.get(0),
                )
                .optional()
                .unwrap();
            raw.map(|v| serde_json::from_str(&v).unwrap())
        };
        let issued = phase("worker-opening").unwrap();
        assert_eq!(issued["operation"], b_op);
        assert_eq!(issued["message"], user["id"]);
        let native = s
            .conversations
            .read_conversation_execution(&self.cid)
            .unwrap()
            .unwrap();
        assert!(native.valid() && native.handles.is_empty());
        assert_eq!(
            native.phase,
            peer_protocol::ConversationExecutionPhase::Stopped
        );
        assert_eq!(issued["native"], json!(native.identity));
        assert_eq!(issued["owner"], json!(native.owner));
        let stamp = |stage: &str| {
            json!({"stage":stage,"dispatch":issued["dispatch"],
            "command":format!("{:x}",Sha256::digest(issued.to_string().as_bytes()))})
        };
        assert_eq!(phase("worker-opening-use"), Some(stamp("consumed")));
        assert_eq!(
            phase("worker-opening-local"),
            self.confirmed.then(|| stamp("local-append"))
        );
        if let Some(k) = &self.key {
            let record = crate::supervisor::checkpoint::worker_store(&self.home)
                .require(ws, MatterQuery::worker_opening(&k.matter_id, &b_op))
                .unwrap()
                .unwrap();
            assert_eq!(record.command, issued);
            assert_eq!(record.decision.as_deref(), Some("consumed"));
            assert_eq!(record.local, self.confirmed);
        }
        issued
    }
}

#[tokio::test]
async fn interrupted_pair() {
    const MODE: &str = "PEER_TEST_INTERRUPTED_PAIR";
    match std::env::var(MODE).as_deref() {
        Ok("read") => {
            let (sample, digest): (Sample, String) = serde_json::from_slice(
                &fs::read(std::env::temp_dir().join("observed.json")).unwrap(),
            )
            .unwrap();
            assert!(sample.home.starts_with(std::env::temp_dir()));
            assert_eq!(sample.check(true), digest);
        }
        Ok(mode) => {
            let matter = mode.starts_with("matter");
            let confirmed = mode.ends_with("lost");
            let stop = if matter {
                Stop::MatterPair
            } else {
                CUT.set(if confirmed {
                    Cut::LostReply
                } else {
                    Cut::BeforeAck
                });
                Stop::SoloSeries
            };
            run_sample(matter, stop, Some(confirmed)).await;
        }
        Err(_) => {
            let mut failed = Vec::new();
            for case in ["matter-unknown", "matter-lost", "solo-unknown", "solo-lost"] {
                let dir = tempdir().unwrap();
                for mode in [case, "read"] {
                    if mode == "read" {
                        assert!(dir.path().join("observed.json").exists());
                    }
                    let status = Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            std::thread::current().name().unwrap(),
                            "--test-threads=1",
                            "--nocapture",
                        ])
                        .env("TMPDIR", dir.path())
                        .env("TMP", dir.path())
                        .env("TEMP", dir.path())
                        .env(MODE, mode)
                        .status()
                        .unwrap();
                    if !status.success() {
                        failed.push((case, mode));
                        break;
                    }
                }
            }
            assert!(failed.is_empty(), "{failed:?}");
        }
    }
}
