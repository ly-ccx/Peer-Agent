//! A write is confirmed only by a new, matching instance snapshot.
use crate::session::{Session, call, id, rows};
use nsh_core::prelude::*;
use serde_json::{Value as V, json};

#[derive(Clone, Copy)]
pub struct Engines {
    pub snapshot: Signal<V>,
    pub selected: Signal<String>,
    pub status: Signal<String>,
    pending: Signal<V>,
    flight: Signal<String>,
}
impl Engines {
    pub fn new() -> Self {
        Self {
            snapshot: signal(V::Null),
            selected: signal(String::new()),
            status: signal(String::new()),
            pending: signal(V::Null),
            flight: signal(String::new()),
        }
    }
    pub fn refresh(self) {
        if !self.pending.get_untracked().is_null() {
            return;
        }
        self.status.set("正在检测…".into());
        self.read()
    }
    fn read(self) {
        let token = id();
        self.flight.set(token.clone());
        call("runtime.instances.list", json!({"_flight":token}))
    }
    pub fn change(self, instance: &str, action: &str) {
        if !self.pending.get_untracked().is_null() || !self.flight.get_untracked().is_empty() {
            return;
        }
        let snapshot = self.snapshot.get_untracked();
        let Some(mut row) = instances(&snapshot)
            .into_iter()
            .find(|r| r["instanceId"] == instance)
        else {
            return;
        };
        let mut req = json!({"expectedRevision":snapshot["revision"]});
        let method = match action {
            "default" => {
                req["instanceId"] = json!(instance);
                "runtime.instances.setDefault"
            }
            "toggle" | "idle" | "add" => {
                if action == "toggle" {
                    if row["builtin"] == true {
                        return;
                    }
                    row["enabled"] = json!(row["enabled"] != true);
                } else if action == "idle" {
                    row["idleReleaseMinutes"] = json!(match row["idleReleaseMinutes"].as_u64() {
                        Some(30) => 60,
                        Some(60) => 120,
                        _ => 30,
                    });
                }
                req["instance"] = settings(row);
                "runtime.instances.upsert"
            }
            _ => return,
        };
        self.status.set("保存后将重新核对…".into());
        self.pending.set(req.clone());
        call(method, req)
    }
    pub fn receive(self, s: Session, method: &str, q: &V, r: &V) {
        if method == "runtime.instances.upsert" || method == "runtime.instances.setDefault" {
            if r["revision"].is_u64() {
                self.pending
                    .update(|v| v["revision"] = r["revision"].clone());
            }
            self.read();
            return;
        }
        if q["_flight"] != self.flight.get_untracked() {
            return;
        }
        if r["ok"] == false || !r["revision"].is_u64() {
            self.status.set("未能核对设置，请重新检测".into());
            self.pending.set(V::Null);
            self.flight.set(String::new());
            return;
        }
        if method == "runtime.instances.list" {
            let pending = self.pending.get_untracked();
            if !pending.is_null() {
                let ok = confirmed(&pending, r);
                self.status.set(
                    if ok {
                        "已保存并回读"
                    } else {
                        "变更未确认，已重读当前设置"
                    }
                    .into(),
                );
                println!("{}", json!({"verified":ok,"revision":r["revision"]}));
                self.pending.set(V::Null);
            }
            self.snapshot.set(r.clone());
            call(
                "runtime.instances.probe",
                json!({"all":true,"_flight":q["_flight"]}),
            );
        } else {
            self.flight.set(String::new());
            let snapshot = self.snapshot.get_untracked();
            if r["revision"] != snapshot["revision"] {
                s.composer.probes.set(vec![]);
                self.status.set("配置已更新，请重新检测".into());
                return;
            }
            let probes = rows(&r["probes"]);
            if self.status.get_untracked() == "正在检测…" {
                self.status.set("检测完成".into())
            }
            println!(
                "{}",
                json!({"probes":probes.len(),"models":probes.iter().map(crate::composer::models).collect::<Vec<_>>(),"revision":r["revision"],"defaultInstanceId":snapshot["defaultInstanceId"],"idle":instances(&snapshot).iter().map(|v|v["idleReleaseMinutes"].clone()).collect::<Vec<_>>(),"enabled":instances(&snapshot).iter().map(|v|v["enabled"].clone()).collect::<Vec<_>>() })
            );
            s.composer.probes.set(probes)
        }
    }
}
pub fn instances(snapshot: &V) -> Vec<V> {
    let mut rows = rows(&snapshot["instances"])
        .into_iter()
        .chain(rows(&snapshot["discoveredInstances"]))
        .collect::<Vec<_>>();
    rows.sort_by_key(|v| v["builtin"] != true);
    rows
}
fn settings(mut row: V) -> V {
    if let Some(map) = row.as_object_mut() {
        map.retain(|k, _| {
            matches!(
                k.as_str(),
                "instanceId"
                    | "manifestId"
                    | "displayName"
                    | "enabled"
                    | "authMode"
                    | "binaryPath"
                    | "configDir"
                    | "launchArgs"
                    | "idleReleaseMinutes"
            )
        });
    }
    row
}
fn confirmed(q: &V, r: &V) -> bool {
    q["revision"].is_u64()
        && q["revision"] == r["revision"]
        && if q["instanceId"].is_string() {
            r["defaultInstanceId"] == q["instanceId"]
        } else {
            rows(&r["instances"])
                .into_iter()
                .any(|v| settings(v) == q["instance"])
        }
}
#[test]
fn require_matching_receipt_and_readback() {
    let q = json!({"revision":1,"instance":{"instanceId":"a","enabled":false}});
    assert!(confirmed(
        &q,
        &json!({"revision":1,"instances":[{"instanceId":"a","enabled":false,"builtin":false}]})
    ));
    assert!(!confirmed(
        &q,
        &json!({"revision":1,"instances":[{"instanceId":"a","enabled":true}]})
    ));
    assert!(!confirmed(
        &json!({"instanceId":"a"}),
        &json!({"defaultInstanceId":"a"})
    ));
}
