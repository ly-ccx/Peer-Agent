//! Filter controls shared by settings and the compact quota inspector.
use crate::{
    rpc::{
        UnifiedUsageState,
        usage::activity::{ActivityQuery, project},
    },
    state::RuntimeBridge,
    ui::{
        native_menu::{Item, menu_button},
        theme::FrostTheme,
    },
};
use nsh_core::{element::View, prelude::*};

fn choices(
    options: &[(String, String)],
    all: &str,
    current: Option<&str>,
    select: impl Fn(Option<String>) + Copy + 'static,
) -> Vec<Option<Item>> {
    std::iter::once((None, all.to_owned()))
        .chain(
            options
                .iter()
                .map(|(id, name)| (Some(id.clone()), name.clone())),
        )
        .map(|(id, name)| {
            let checked = current == id.as_deref();
            let mut item = Item::new(name, move || select(id.clone()));
            item.checked = checked;
            Some(item)
        })
        .collect()
}

pub fn selection(
    theme: Signal<FrostTheme>,
    options: Vec<(String, String)>,
    selected: Signal<Option<String>>,
    all: &'static str,
) -> View {
    let options = std::rc::Rc::new(options);
    view().min_w_0().child(dynamic(move || {
        let current = selected.get();
        let label = options
            .iter()
            .find(|(id, _)| Some(id) == current.as_ref())
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| all.into());
        let list = options.clone();
        menu_button(theme, label, move || {
            choices(&list, all, current.as_deref(), move |id| selected.set(id))
        })
    }))
}

pub fn sources(theme: Signal<FrostTheme>, zh: bool, logs: Signal<Vec<&'static str>>) -> View {
    menu_button(
        theme,
        if zh {
            "本机日志来源"
        } else {
            "Local logs"
        }
        .into(),
        move || {
            let mut header = Item::new(
                if zh {
                    "本次查看时读取本机日志"
                } else {
                    "Local logs for this view"
                },
                || {},
            );
            header.disabled = true;
            let mut items = vec![Some(header), None];
            for (key, name) in [
                ("codex", "Codex"),
                ("claude_code", "Claude Code"),
                ("antigravity", "Antigravity"),
            ] {
                let mut item = Item::new(name, move || {
                    logs.update(|l| {
                        if l.contains(&key) {
                            l.retain(|k| *k != key)
                        } else {
                            l.push(key)
                        }
                    })
                });
                item.checked = logs.with_untracked(|l| l.contains(&key));
                items.push(Some(item))
            }
            items
        },
    )
}
pub fn activity(
    usage: Memo<UnifiedUsageState>,
    query: Memo<ActivityQuery>,
    facet: Signal<usize>,
    refresh: Signal<u64>,
) -> Memo<UnifiedUsageState> {
    let data = signal(None);
    let last_query = signal(None);
    let generation = signal(0u64);
    effect(move || {
        let request = query.get();
        let _ = refresh.get();
        let id = generation.get_untracked() + 1;
        generation.set(id);
        if last_query.get_untracked().as_ref() != Some(&request) {
            last_query.set(Some(request.clone()));
            data.set(None);
        }
        let _read = spawn(async move {
            let snap = RuntimeBridge::global().usage_activity(request).await;
            if generation.try_get() == Some(id)
                && (snap.is_some() || data.get_untracked().is_none())
            {
                let _ = data.try_set(Some(snap.unwrap_or_default()));
            }
        });
    });
    computed(move || {
        let q = query.get();
        let source = usage.get();
        // The cache is scoped to this exact filter, never a different channel or period.
        let raw = data.get();
        let snap_wire = raw
            .as_ref()
            .and_then(|v| {
                serde_json::from_value::<peer_contract::wire::UsageSnapshot>(v.clone()).ok()
            })
            .unwrap_or_default();
        let mut out = project(
            &source,
            &snap_wire,
            &q,
            ["byModel", "byChannel", "byRuntime", "byRole"][facet.get()],
        );
        out.quota_loading = source.quota_loading;
        out.quota_error = source.quota_error;
        if out.data_source_note == "unavailable" && (raw.is_none() || source.quota_loading) {
            out.data_source_note = "loading".into();
        }
        out
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn menu_checks_exact_identity_and_has_a_reset() {
        let options = [("a".into(), "Peer".into()), ("b".into(), "Peer".into())];
        for (id, index) in [(None, 0), (Some("b"), 2)] {
            let items = super::choices(&options, "All", id, |_| {});
            assert_eq!(items.iter().flatten().filter(|i| i.checked).count(), 1);
            assert!(items[index].as_ref().unwrap().checked);
        }
    }
}
