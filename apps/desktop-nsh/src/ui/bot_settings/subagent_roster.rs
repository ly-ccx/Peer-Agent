//! Bot-scoped drawer. The draft owns its picker, revision and confirmation.
use crate::{
    rpc::{RuntimeBinding, RuntimeCatalogState},
    state::{AppCommand, subagent_roster::RosterState},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        composer::runtime_capsule::{
            roster_summary, unified_runtime_capsule_trigger, unified_runtime_popover_overlay,
        },
        controls::{frost_switch_on_change, raised_section_card, recessed_input, secondary_button},
        i18n::UiStrings,
        icons::{PeerIconName, executor_brand_icon},
        runtime_fields::RuntimeFields,
        shell_wave4::SettingsDispatch,
        theme::{FONT_STACK_MONO, FrostTheme},
    },
};
use nsh_core::{element::View, geometry::px, prelude::*};
use serde_json::{Value, json};
use std::rc::Rc;
fn field(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}
fn binding(row: &Value, catalog: &RuntimeCatalogState) -> Option<RuntimeBinding> {
    let id = row["runtimeInstanceId"]
        .as_str()
        .filter(|id| !id.trim().is_empty())?;
    let model = row["modelId"].as_str().filter(|id| !id.trim().is_empty())?;
    let engine = catalog.roster_engine(id);
    Some(RuntimeBinding {
        kind: engine.map(|e| e.kind.clone()).unwrap_or_default(),
        instance_id: Some(id.into()),
        model: Some(model.into()),
        effort: row["reasoningEffort"].as_str().map(str::to_owned),
        acp_product_id: engine.and_then(|e| e.acp_product_id.clone()),
        fast_mode: None,
    })
}

fn dispatch_status(row: &Value, confirmed: bool) -> (&'static str, bool) {
    match (row["state"].as_str(), row["available"].as_bool()) {
        (Some("ready"), Some(true)) if confirmed => ("已就绪 · 自动可派", true),
        (Some("connected"), Some(true)) if confirmed => ("已连接 · 自动可派", true),
        (Some("login_required"), Some(false)) => ("未登录 · 暂不盲派", false),
        (Some("unavailable"), Some(false)) => ("模型不可用 · 暂不可派", false),
        (Some("offline"), Some(false)) => ("离线 · 暂不可派", false),
        (Some("ROSTER_MODEL_INVALID"), Some(false)) => ("模型或思考力度尚未确认", false),
        (Some("RUNTIME_INSTANCE_NOT_FOUND"), Some(false)) => ("未找到已配置的引擎", false),
        (Some("RUNTIME_INSTANCE_DISABLED"), Some(false)) => ("引擎已停用 · 暂不可派", false),
        (Some("restricted" | "ROSTER_RESTRICTED"), Some(false)) => ("引擎受限 · 暂不可派", false),
        _ => ("尚未确认", false),
    }
}

type Submit = Rc<dyn Fn(Value, Value)>;

fn confirmed(s: &RosterState) -> bool {
    !s.unconfirmed && s.data["registrationId"].is_string() && s.data["revision"].is_u64()
}

// Preserve compare-and-set against the revision the author actually saw.
// Only explicit review rebases the draft to a newer revision.
fn can_submit(s: &RosterState, base: &Value) -> bool {
    confirmed(s) && s.data["registrationId"] == base["registrationId"] && base["revision"].is_u64()
}
#[derive(Clone, Copy)]
struct Draft {
    open: Signal<bool>,
    version: Signal<u64>,
    original: Signal<Value>,
    id: Signal<String>,
    name: Signal<String>,
    description: Signal<String>,
    choice: Signal<Option<RuntimeBinding>>,
    base: Signal<Value>,
    remove: Signal<Option<String>>,
}
impl Draft {
    fn touch(self) {
        self.version
            .set(self.version.get_untracked().wrapping_add(1));
    }
    fn start(self, row: &Value, catalog: &RuntimeCatalogState, base: Value) {
        self.touch();
        self.original.set(row.clone());
        self.base.set(base);
        self.remove.set(None);
        self.id.set(field(row, "id"));
        self.name.set(field(row, "name"));
        self.description.set(field(row, "description"));
        self.choice.set(binding(row, catalog));
        self.open.set(true)
    }
    fn form(
        self,
        theme: Signal<FrostTheme>,
        strings: UiStrings,
        catalog: RuntimeCatalogState,
        airspace: OverlayAirspaceCoordinator,
        submit: Submit,
        may_save: Memo<bool>,
    ) -> View {
        provide_context(crate::ui::controls::RosterForm);
        let anchor = signal(nsh_core::element::element_ref());
        let pop = signal(false);
        let choice = computed(move || self.choice.get());
        let motion = crate::ui::motion::Presence::popover(move || pop.get());
        let live = use_context::<RuntimeFields>();
        let save_catalog = catalog.clone();
        let picker = unified_runtime_capsule_trigger(
            theme,
            strings,
            catalog.clone(),
            choice,
            anchor,
            pop,
            airspace,
            true,
            None,
        );
        let overlay = when(
            move || motion.mounted.get(),
            move || {
                unified_runtime_popover_overlay(
                    motion,
                    theme,
                    strings,
                    catalog.clone(),
                    choice,
                    anchor,
                    pop,
                    airspace,
                    Rc::new(move |b| {
                        self.touch();
                        self.choice.set(Some(b))
                    }),
                )
            },
        );
        let p = theme.get().palette();
        let mut v = view()
            .w_full()
            .flex_col()
            .gap(px(7.))
            .p(px(10.))
            .rounded(px(crate::ui::theme::RADIUS_CONTROL))
            .bg(p.paper_sunken);
        if self.original.get_untracked().is_null() {
            v = v.child(recessed_input(
                theme,
                move || self.id.get(),
                "标识，例如 art_3d",
                "点名标识",
                move |v| {
                    self.touch();
                    self.id.set(v.into())
                },
            ));
        } else {
            v = v.child(
                text(self.id.get_untracked())
                    .font_family(FONT_STACK_MONO)
                    .text_size(px(11.))
                    .text_color(p.graphite_soft),
            );
        }
        let warning = signal(false);
        let save = move || {
            let Some(binding) = self.choice.get_untracked() else {
                warning.set(true);
                return;
            };
            let id = self.id.get_untracked();
            let name = self.name.get_untracked();
            let description = self.description.get_untracked();
            if id.is_empty() || name.trim().is_empty() || description.trim().is_empty() {
                warning.set(true);
                return;
            }
            // The picker emits the literal "auto" only for a deliberate ACP selection.
            let Some(model) = binding.model.as_deref().filter(|m| !m.trim().is_empty()) else {
                warning.set(true);
                return;
            };
            // Do not normalize an existing local:peer alias on a name-only edit.
            let instance = binding
                .instance_id
                .as_deref()
                .or_else(|| (binding.kind == "peer").then_some("peer-builtin"))
                .unwrap_or_default();
            let valid = |cat: &RuntimeCatalogState| {
                cat.roster_engine(instance).is_some_and(|e| {
                    (binding.kind.is_empty() || binding.kind == e.kind)
                        && binding
                            .acp_product_id
                            .as_ref()
                            .is_none_or(|p| e.acp_product_id.as_ref() == Some(p))
                        && (model != "auto" || e.kind == "acp")
                })
            };
            if !live.map_or_else(|| valid(&save_catalog), |s| s.catalog.with_untracked(valid)) {
                warning.set(true);
                return;
            }
            let mut item = json!({
                "id": id, "name": name, "description": description,
                "modelId": model,
                "runtimeInstanceId": instance,
            });
            if let Some(effort) = binding.effort {
                item["reasoningEffort"] = json!(effort);
            }
            submit(
                self.base.get_untracked(),
                json!({"action":"upsert","item":item}),
            )
        };
        let actions = view()
            .flex_row()
            .gap(px(6.))
            .child(secondary_button(theme, "取消", None, move || {
                self.open.set(false)
            }))
            .child(
                crate::ui::controls::PeerButton::secondary(theme, "保存")
                    .disabled_when(move || !may_save.get())
                    .on_press(save)
                    .build(),
            );
        v.child(recessed_input(
            theme,
            move || self.name.get(),
            "名称",
            "子 Agent 名称",
            move |v| {
                self.touch();
                self.name.set(v.into())
            },
        ))
        .child(recessed_input(
            theme,
            move || self.description.get(),
            "擅长什么，何时派发",
            "擅长描述",
            move |v| {
                self.touch();
                self.description.set(v.into())
            },
        ))
        .child(picker)
        .child(overlay)
        .child(when(
            move || warning.get(),
            move || {
                text("请填写完整信息并选择执行引擎和模型。")
                    .text_size(px(11.))
                    .text_color(p.state_warn)
            },
        ))
        .child(actions)
    }
}
pub(super) fn card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    ws: String,
    catalog: RuntimeCatalogState,
    airspace: OverlayAirspaceCoordinator,
) -> View {
    let surface = use_context::<RuntimeFields>();
    let send = use_context::<SettingsDispatch>();
    let key = ws.clone();
    let live = computed(move || {
        surface
            .and_then(|s| s.subagents.with(|snap| snap.get(&key).cloned()))
            .unwrap_or_default()
    });
    let draft = Draft {
        open: signal(false),
        version: signal(0),
        original: signal(Value::Null),
        id: signal(String::new()),
        name: signal(String::new()),
        description: signal(String::new()),
        choice: signal(None),
        base: signal(Value::Null),
        remove: signal(None),
    };
    let pending = signal(None::<(String, String, u64)>);
    let checked = signal(false);
    let flash = signal(None::<String>);
    let initial_change = signal(live.get_untracked().changed);
    let change = computed(move || live.with(|s| s.changed.clone()));
    effect(move || {
        let next = change.get();
        if initial_change.get_untracked() == next && !crate::ui::surface_effects::capture() {
            return;
        }
        initial_change.set(next.clone());
        if let Some((id, _)) = next
            && (!crate::ui::motion::reduced() || crate::ui::surface_effects::capture())
        {
            flash.set(Some(id));
            if crate::ui::surface_effects::capture() {
                return;
            }
            let timer = set_timeout(std::time::Duration::from_millis(1050), move || {
                flash.set(None)
            });
            cleanup(move || timer.cancel());
        }
    });
    effect(move || {
        let s = live.get();
        checked.set(s.data["allowChatRosterEdit"] == true);
        if let Some((op, action, version)) = pending.get_untracked() {
            if s.saved.as_ref() == Some(&op) {
                pending.set(None);
                if action == "upsert" && version == draft.version.get_untracked() {
                    draft.open.set(false);
                }
                if action == "remove" {
                    draft.remove.set(None);
                }
            } else if s.failed.as_ref() == Some(&op) || s.unconfirmed || s.data.is_null() {
                pending.set(None);
            }
        }
    });
    let writable = computed(move || pending.with(Option::is_none) && live.with(confirmed));
    let may_save = computed(move || {
        pending.with(Option::is_none) && live.with(|s| draft.base.with(|base| can_submit(s, base)))
    });
    let may_start =
        computed(move || writable.get() && !draft.open.get() && draft.remove.with(Option::is_none));
    let submit: Submit = Rc::new(move |base, edit| {
        if pending.get_untracked().is_some() {
            return;
        }
        if let Some(sender) = &send {
            if edit.is_null() {
                (sender.0)(AppCommand::BotRoster(ws.clone(), None));
                return;
            }
            if !live.with_untracked(|s| can_submit(s, &base)) {
                return;
            }
            let op = format!(
                "drawer-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            let body = json!({"workspaceId":ws,"registrationId":base["registrationId"],"expectedRevision":base["revision"],"operationId":op,"edit":edit});
            pending.set(Some((
                op,
                field(&edit, "action"),
                draft.version.get_untracked(),
            )));
            (sender.0)(AppCommand::BotRoster(ws.clone(), Some(body)));
        }
    });
    let p = theme.get().palette();
    let add_catalog = catalog.clone();
    let toggle = submit.clone();
    let form_catalog = catalog.clone();
    let form_submit = submit.clone();
    if crate::ui::surface_effects::capture()
        && std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref()
            == Ok("r32-bot-drawer-roster-edit-form")
    {
        let data = live.get_untracked().data;
        draft.start(&data["items"][0], &catalog, data.clone());
    }
    raised_section_card(theme)
        .w_full()
        .flex_col()
        .gap(px(10.))
        .px(px(14.))
        .py(px(13.))
        .rounded(px(crate::ui::theme::RADIUS_INSET))
        .child(
            view()
                .w_full()
                .flex_col()
                .gap(px(4.))
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            text("子 Agent 点名册")
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(13.))
                                .text_color(p.graphite_base),
                        )
                        .child(
                            crate::ui::controls::PeerButton::secondary(theme, "添加")
                                .height(28.0)
                                .padding_x(10.0)
                                .icon_leading(PeerIconName::Plus, 11.0)
                                .disabled_when(move || !may_start.get())
                                .on_press(move || {
                                    if may_start.get_untracked() {
                                        draft.start(
                                            &Value::Null,
                                            &add_catalog,
                                            live.get_untracked().data,
                                        )
                                    }
                                })
                                .build(),
                        ),
                )
                .child(
                    text(if strings.locale.is_zh() {
                        "新任务未点名时，只有一名可派就由其执行，多名由主 Bot 选。无人可派时用默认引擎。"
                    } else {
                        "For new unassigned tasks, the bot picks among available workers. A sole worker is selected automatically. With none, the default engine runs."
                    })
                        .text_size(px(11.))
                        .text_color(p.graphite_soft),
                ),
        )
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(crate::ui::theme::RADIUS_CHIP))
                .bg(p.control_fill)
                .child(
                    text("允许我在对话里让主 Bot 直接修改点名册")
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(p.graphite_base),
                )
                .child(
                    frost_switch_on_change(
                        theme,
                        checked,
                        "",
                        Rc::new(move |v| {
                            let data = live.get_untracked().data;
                            checked.set(data["allowChatRosterEdit"] == true);
                            if data["revision"].is_u64() {
                                toggle(data, json!({"action":"setEditAllowed","allowed":v}))
                            }
                        }),
                    )
                    .label("允许对话修改点名册")
                    .disabled(move || !writable.get()),
                ),
        )
        .child(when(
            move || draft.open.get(),
            move || {
                draft.form(
                    theme,
                    strings,
                    form_catalog.clone(),
                    airspace,
                    form_submit.clone(),
                    may_save,
                )
            },
        ))
        .child(dynamic(move || {
            let state = live.get();
            let needs_read = !confirmed(&state);
            let RosterState { data, error, unconfirmed, .. } = state;
            let catalog = surface
                .map(|s| s.catalog.get())
                .unwrap_or_else(|| catalog.clone());
            let mut col = view().w_full().flex_col().gap(px(8.));
            if error.is_some() || needs_read {
                let retry = submit.clone();
                col = col
                    .child(text(error.clone().unwrap_or_else(|| {
                        if draft.open.get() {
                            "点名册尚未确认，草稿已保留。请重新读取后核对。".into()
                        } else if unconfirmed {
                            "上次修改的结果尚未确认，请重新读取点名册。".into()
                        } else {
                            "尚未确认点名册，请重新读取。".into()
                        }
                    }))
                        .text_size(px(12.)).text_color(p.state_warn))
                    .child(secondary_button(theme, "重新读取", None, move || {
                        retry(Value::Null, Value::Null)
                    }).disabled(move || pending.with(Option::is_some)));
            }
            if draft.open.get()
                && data["registrationId"].is_string()
                && draft
                    .base
                    .with(|b| b["registrationId"] != data["registrationId"])
            {
                col = col.child(
                    text("机器人已更换，草稿未保存。请取消后重新核对。")
                        .text_size(px(12.))
                        .text_color(p.state_warn),
                );
            } else if draft.open.get() && !needs_read && draft.base.with(|b| b["revision"] != data["revision"]) {
                col = col.child(secondary_button(
                    theme,
                    "已核对新值，保留草稿",
                    None,
                    {
                        let reviewed = data.clone();
                        move || {
                            if live.with_untracked(|s| s.data == reviewed && !s.unconfirmed) {
                                draft.base.set(reviewed.clone());
                            }
                        }
                    },
                ));
            }
            if data["items"].as_array().is_some_and(Vec::is_empty) {
                col = col.child(
                    text(if data["allowChatRosterEdit"] == false {
                        "暂无专属子 Agent，点击「添加」开始配置。"
                    } else {
                        "暂无专属子 Agent，可点击「添加」或在对话中配置。"
                    })
                    .text_size(px(12.))
                    .text_color(p.graphite_soft),
                );
            }
            for row in data["items"].as_array().into_iter().flatten() {
                let id = field(row, "id");
                let b = binding(row, &catalog);
                let (kind, manifest, model, effort) = roster_summary(&catalog, b.as_ref(), strings);
                let label = if effort.is_empty() {
                    model
                } else {
                    format!("{model} · {effort}")
                };
                let confirmed = b.as_ref().is_some_and(|b| !b.kind.is_empty());
                let (status, available) = if unconfirmed {
                    ("尚未确认", false)
                } else {
                    dispatch_status(row, confirmed)
                };
                let color = if available {
                    p.state_success
                } else {
                    p.state_warn
                };
                let current = row.clone();
                let edit_base = data.clone();
                let remove_base = data.clone();
                let cat = catalog.clone();
                let remove = submit.clone();
                let footer = view()
                    .w_full()
                    .items_center()
                    .flex_row()
                    .gap(px(6.))
                    .child(
                        view()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded(px(crate::ui::theme::RADIUS_PILL))
                            .bg(color),
                    )
                    .child(
                        text(status)
                            .text_size(px(11.))
                            .text_color(p.graphite_soft)
                            .flex_1(),
                    );
                let footer = if draft.remove.get().as_ref() == Some(&id) {
                    let target = id.clone();
                    footer
                        .child(secondary_button(theme, "取消", None, move || {
                            draft.remove.set(None)
                        }))
                        .child(secondary_button(theme, "确认移除", None, move || {
                            remove(
                                draft.base.get_untracked(),
                                json!({"action":"remove","id":target}),
                            )
                        }).disabled(move || !may_save.get()))
                } else {
                    let target = id.clone();
                    footer
                        .child(
                            secondary_button(theme, "编辑", None, move || {
                                if may_start.get_untracked() {
                                    draft.start(&current, &cat, edit_base.clone())
                                }
                            })
                            .disabled(move || !may_start.get())
                            .h(px(24.)),
                        )
                        .child(
                            secondary_button(theme, "移除", None, move || {
                                if may_start.get_untracked() {
                                    draft.base.set(remove_base.clone());
                                    draft.remove.set(Some(target.clone()))
                                }
                            })
                            .disabled(move || !may_start.get())
                            .h(px(24.)),
                        )
                };
                col = col.child(
                    view()
                        .w_full()
                        .flex_col()
                        .gap(px(6.))
                        .px(px(11.))
                        .py(px(10.))
                        .rounded(px(crate::ui::theme::RADIUS_CONTROL))
                        .bg(if flash.get().as_ref() == Some(&id) {
                            p.state_success_soft
                        } else {
                            p.paper_sunken
                        })
                        .child(
                            view()
                                .w_full()
                                .flex_row()
                                .gap(px(6.))
                                .items_center()
                                .child(
                                    text(field(row, "name"))
                                        .text_size(px(12.5))
                                        .text_color(p.graphite_base)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate(),
                                )
                                .child(
                                    text(id)
                                        .font_family(FONT_STACK_MONO)
                                        .text_size(px(10.))
                                        .text_color(p.graphite_soft)
                                        .flex_1()
                                        .truncate(),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(4.))
                                        .rounded(px(crate::ui::theme::RADIUS_CONTROL))
                                        .px(px(7.))
                                        .py(px(4.))
                                        .bg(p.control_fill)
                                        .max_w(px(190.))
                                        .child(executor_brand_icon(
                                            &kind,
                                            manifest.as_deref(),
                                            12.,
                                            theme.get().is_dark(),
                                        ))
                                        .child(
                                            text(label)
                                                .text_size(px(11.))
                                                .text_color(p.graphite_base)
                                                .truncate(),
                                        ),
                                ),
                        )
                        .child(
                            text(field(row, "description"))
                                .text_size(px(11.5))
                                .text_color(p.graphite_soft),
                        )
                        .child(footer),
                );
            }
            col
        }))
}
pub(crate) fn receipt(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    name: &str,
    r: &Value,
) -> View {
    let p = theme.get().palette();
    let item = &r["item"];
    let verb = match r["action"].as_str() {
        Some("add") => "新增",
        Some("remove") => "移除",
        _ => "修改",
    };
    let catalog = use_context::<RuntimeFields>()
        .map(|f| f.catalog.get())
        .unwrap_or_default();
    let (_, _, model, effort) = roster_summary(&catalog, binding(item, &catalog).as_ref(), strings);
    raised_section_card(theme)
        .self_start()
        .flex_col()
        .gap(px(6.))
        .p(px(12.))
        .child(
            text(format!("{name} · 子 Agent 点名册已更新"))
                .text_color(p.graphite_base)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(13.)),
        )
        .child(
            text(format!(
                "{verb}  {}  ·  {}  ·  {}  {}",
                field(item, "name"),
                field(item, "id"),
                model,
                effort
            ))
            .text_color(p.graphite_soft)
            .text_size(px(12.)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rpc::runtime::decode_runtime_catalog_with_llm, ui::i18n::Locale};

    #[test]
    fn roster_keeps_exact_instances_and_model_across_product_dedup_and_reordering() {
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let mut instances:peer_contract::wire::Instances=serde_json::from_value(json!({"instances":[
            {"instanceId":"cursor-default","kind":"acp","manifestId":"cursor","enabled":true},
            {"instanceId":"nsh-engine-1","kind":"acp","manifestId":"antigravity-acp","enabled":true},
            {"instanceId":"antigravity-acp-default","kind":"acp","manifestId":"antigravity-acp","enabled":true},
            {"instanceId":"peer-builtin","kind":"peer","enabled":true},
            {"instanceId":"codex-default","kind":"codex","enabled":true},
            {"instanceId":"claude-default","kind":"claude_code","enabled":true}
        ]})).unwrap();
        for _ in 0..2 {
            instances.instances.reverse();
            let mut cat =
                decode_runtime_catalog_with_llm(None, Some(&instances), None, &[], None, None);
            assert_eq!(cat.engines.len(), 5);
            let engines = cat.roster_instances.as_mut().unwrap();
            for e in engines {
                e.models.push(crate::rpc::RuntimeModelOption {
                    id: "neon".into(),
                    label: if e.id == "antigravity-acp-default" {
                        "Gemini Neon"
                    } else {
                        "Wrong"
                    }
                    .into(),
                    ..Default::default()
                });
            }
            for (id, kind) in [
                ("local:peer", "peer"),
                ("peer-builtin", "peer"),
                ("codex-default", "codex"),
                ("claude-default", "claude_code"),
                ("nsh-engine-1", "acp"),
                ("antigravity-acp-default", "acp"),
            ] {
                let b = binding(
                    &json!({"runtimeInstanceId":id,"modelId":"neon","reasoningEffort":"xhigh"}),
                    &cat,
                )
                .unwrap();
                assert_eq!(b.kind, kind);
                assert_eq!(b.instance_id.as_deref(), Some(id));
                if id == "antigravity-acp-default" {
                    assert_eq!(
                        roster_summary(&cat, Some(&b), strings),
                        (
                            "acp".into(),
                            Some("antigravity-acp".into()),
                            "Gemini Neon".into(),
                            "极高".into()
                        )
                    );
                }
            }
            let saved = json!({"runtimeInstanceId":"retired","modelId":"neon","state":"connected","available":true});
            let b = binding(&saved, &cat).unwrap();
            assert!(b.kind.is_empty() && b.acp_product_id.is_none());
            assert_eq!(roster_summary(&cat, Some(&b), strings).2, "neon");
            assert_eq!(dispatch_status(&saved, false), ("尚未确认", false));
        }
    }

    #[test]
    fn roster_missing_is_not_auto_and_unverified_is_not_offline() {
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let cat = RuntimeCatalogState::default();
        for item in [
            json!({}),
            json!({"modelId":"auto"}),
            json!({"runtimeInstanceId":"x"}),
            json!({"runtimeInstanceId":"x","modelId":" "}),
        ] {
            assert!(binding(&item, &cat).is_none());
            assert_eq!(roster_summary(&cat, None, strings).2, "尚未确认");
            assert_eq!(dispatch_status(&item, true), ("尚未确认", false));
        }
        let auto = binding(&json!({"runtimeInstanceId":"x","modelId":"auto"}), &cat);
        assert_eq!(
            roster_summary(&cat, auto.as_ref(), strings).2,
            "引擎自动选模"
        );
        for state in [
            "ready",
            "connected",
            "offline",
            "login_required",
            "RUNTIME_INSTANCE_DISABLED",
            "RUNTIME_INSTANCE_NOT_FOUND",
            "unavailable",
            "ROSTER_MODEL_INVALID",
            "restricted",
            "unknown",
        ] {
            let row = json!({"state":state,"available":false});
            assert!(!dispatch_status(&row, true).1);
            let row = json!({"state":state,"available":true});
            assert_eq!(
                dispatch_status(&row, true).1,
                matches!(state, "ready" | "connected")
            );
        }
    }
}
