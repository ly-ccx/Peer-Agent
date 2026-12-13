//! Keep API spend and subscription equivalents in the currency maps supplied by Core.
use crate::session::{call, id, rows};
use nsh_core::prelude::*;
use serde_json::{Value as V, json};

#[derive(Clone, Copy)]
pub struct Ledger {
    pub data: Signal<V>,
    pub quotas: Signal<Vec<V>>,
    pub cache: Signal<Option<f64>>,
    pub logs: Signal<bool>,
    pub activity: Signal<bool>,
    pub day: Signal<String>,
    flight: Signal<String>,
}
impl Ledger {
    pub fn new() -> Self {
        Self {
            data: signal(V::Null),
            quotas: signal(vec![]),
            cache: signal(None),
            logs: signal(false),
            activity: signal(false),
            day: signal(String::new()),
            flight: signal(String::new()),
        }
    }
    pub fn refresh(self, force: bool) {
        let token = id();
        self.flight.set(token.clone());
        self.quotas.set(vec![]);
        call(
            "classic.llm.catalog",
            json!({"_flight":token,"_force":force}),
        );
        self.cache.set(None);
        // L2 requires a deliberate opt-in for this session.
        let logs = if self.logs.get_untracked() {
            vec!["codex", "claude_code"]
        } else {
            vec![]
        };
        call(
            "usage.snapshot",
            json!({"_flight":token,"window":"30d","timezone":"Asia/Shanghai","includeDaily":true,"includeActivity":true,"activityInterval":"day","localLogs":logs,"refreshRuntime":true,"forceRefresh":force,"filters":{"limit":1}}),
        );
        call("classic.usage.cacheHitRate", json!({"_flight":token}));
    }
    pub fn cancel_refresh(self) {
        self.flight.set(String::new());
    }
    pub fn toggle_logs(self) {
        self.logs.update(|v| *v = !*v);
        self.data.set(V::Null);
        self.refresh(true)
    }
    pub fn receive(self, method: &str, q: &V, mut r: V) {
        if q["_flight"] != self.flight.get_untracked() {
            return;
        }
        if method == "classic.usage.cacheHitRate" {
            self.cache.set(r["raw"]["hitRate"].as_f64());
            return;
        }
        if method == "classic.llm.catalog" {
            let groups = rows(&r)
                .into_iter()
                .filter_map(|m| {
                    m["providerId"]
                        .as_str()
                        .filter(|g| !g.is_empty())
                        .map(str::to_owned)
                })
                .collect::<std::collections::BTreeSet<_>>();
            for group in groups {
                call(
                    "usage.snapshot",
                    json!({"_flight":q["_flight"],"filters":{"groupId":group},"includeLocalLedger":false,"refreshSubscription":true,"refreshVendor":true,"forceRefresh":q["_force"]}),
                );
            }
            return;
        }
        let cards = rows(&r["quotaChannels"]);
        if q["filters"]["groupId"].is_string() {
            let attempt = q["_poll"].as_u64().unwrap_or(0);
            if r["refreshInProgress"] == true && attempt < 30 {
                let mut next = q.clone();
                next["_poll"] = json!(attempt + 1);
                next["forceRefresh"] = json!(false);
                set_timeout(std::time::Duration::from_millis(300), move || {
                    if next["_flight"] == self.flight.get_untracked() {
                        call("usage.snapshot", next)
                    }
                });
            } else {
                self.quotas.update(|a| a.extend(cards))
            }
            return;
        }
        self.quotas.update(|a| a.extend(cards));
        if let Some(days) = r["daily"].as_array_mut() {
            days.drain(..days.len().saturating_sub(21));
        }
        println!(
            "{}",
            json!({"days":rows(&r["daily"]).len(),"quotaWindows":self.quotas.with_untracked(|v|v.iter().map(|c|rows(&c["windows"]).len()).sum::<usize>()),"l2Enabled":self.logs.get_untracked()})
        );
        self.data.set(r)
    }
    pub fn select(self, date: String) {
        self.day.set(date);
        self.activity.set(true);
    }
}
pub fn amounts(v: &V) -> Vec<String> {
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let x = v.as_f64()?;
            Some(if x != 0. && x.abs() < 0.01 {
                format!("{k}  {x}")
            } else {
                format!("{k}  {x:.2}")
            })
        })
        .collect()
}
pub fn requests(snapshot: &V, date: &V) -> String {
    let Some(v) = rows(&snapshot["activity"]["trend"])
        .into_iter()
        .find(|r| r["period"] == *date)
    else {
        return "—".into();
    };
    match (
        v["providerRequestCount"].as_u64(),
        v["unknownRequestCounts"].as_u64(),
    ) {
        (Some(n), Some(0)) => n.to_string(),
        (Some(n), _) if n > 0 => format!("至少 {n}"),
        _ => "待确认".into(),
    }
}
#[test]
fn never_combines_currencies_or_invents_zero() {
    assert_eq!(
        amounts(&json!({"USD":1.25,"CNY":9,"EUR":0.0002})),
        ["CNY  9.00", "EUR  0.0002", "USD  1.25"]
    );
    assert!(amounts(&V::Null).is_empty());
    assert_eq!(
        requests(
            &json!({"activity":{"trend":[{"period":"x","providerRequestCount":0,"unknownRequestCounts":1}]}}),
            &json!("x")
        ),
        "待确认"
    )
}
