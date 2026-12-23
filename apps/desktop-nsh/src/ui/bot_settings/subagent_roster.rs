//! Bot-scoped drawer. The draft owns its picker, revision and confirmation.
use crate::{
    rpc::{RuntimeBinding, RuntimeCatalogState},
    state::{AppCommand, subagent_roster::RosterState},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        composer::runtime_capsule::{
            resolve_capsule_summary, unified_runtime_capsule_trigger,
            unified_runtime_popover_overlay,
        },
        controls::{frost_switch_on_change, raised_section_card, recessed_input, secondary_button},
        i18n::UiStrings,
        icons::{PeerIconName, executor_brand_icon, peer_icon},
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
fn binding(row: &Value, catalog: &RuntimeCatalogState) -> RuntimeBinding {
    let id = field(row, "runtimeInstanceId");
    let engine = catalog.engines.iter().find(|e| {
        e.instance_id.as_deref() == Some(&id)
            || e.id == id
            || (e.kind == "peer" && matches!(id.as_str(), "peer-builtin" | "local:peer"))
    });
    RuntimeBinding {
        kind: engine
            .map(|e| e.kind.clone())
            .unwrap_or_else(|| "acp".into()),
        instance_id: Some(id),
        model: row["modelId"]
            .as_str()
            .filter(|m| *m != "auto")
            .map(str::to_owned),
        effort: row["reasoningEffort"].as_str().map(str::to_owned),
        acp_product_id: engine.and_then(|e| e.acp_product_id.clone()),
        fast_mode: None,
    }
}
type Submit = Rc<dyn Fn(Value, Value)>;
#[derive(Clone, Copy)]
struct Draft {
    open: Signal<bool>,
    original: Signal<Value>,
    id: Signal<String>,
    name: Signal<String>,
    description: Signal<String>,
    choice: Signal<Option<RuntimeBinding>>,
    base: Signal<Value>,
    remove: Signal<Option<String>>,
}
impl Draft {
    fn start(self, row: &Value, catalog: &RuntimeCatalogState, base: Value) {
        self.original.set(row.clone());
        self.base.set(base);
        self.remove.set(None);
        self.id.set(field(row, "id"));
        self.name.set(field(row, "name"));
        self.description.set(field(row, "description"));
        self.choice
            .set((!row.is_null()).then(|| binding(row, catalog)));
        self.open.set(true)
    }
    fn form(
        self,
        theme: Signal<FrostTheme>,
        strings: UiStrings,
        catalog: RuntimeCatalogState,
        airspace: OverlayAirspaceCoordinator,
        submit: Submit,
    ) -> View {
        provide_context(crate::ui::controls::RosterForm);
        let anchor = signal(nsh_core::element::element_ref());
        let pop = signal(false);
        let choice = computed(move || self.choice.get());
        let motion = crate::ui::motion::Presence::popover(move || pop.get());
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
                    Rc::new(move |b| self.choice.set(Some(b))),
                )
            },
        );
        let p = theme.get().palette();
        let mut v = view()
            .w_full()
            .flex_col()
            .gap(px(7.))
            .p(px(10.))
            .rounded(px(10.))
            .bg(p.paper_sunken);
        if self.original.get_untracked().is_null() {
            v = v.child(recessed_input(
                theme,
                move || self.id.get(),
                "标识，例如 art_3d",
                "点名标识",
                move |v| self.id.set(v.into()),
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
            let instance = if binding.kind == "peer" {
                "peer-builtin"
            } else {
                binding.instance_id.as_deref().unwrap_or_default()
            };
            let mut item = json!({
                "id": id, "name": name, "description": description,
                "modelId": binding.model.as_deref().unwrap_or("auto"),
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
            .child(secondary_button(theme, "保存", None, save));
        v.child(recessed_input(
            theme,
            move || self.name.get(),
            "名称",
            "子 Agent 名称",
            move |v| self.name.set(v.into()),
        ))
        .child(recessed_input(
            theme,
            move || self.description.get(),
            "擅长什么，何时派发",
            "擅长描述",
            move |v| self.description.set(v.into()),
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
        original: signal(Value::Null),
        id: signal(String::new()),
        name: signal(String::new()),
        description: signal(String::new()),
        choice: signal(None),
        base: signal(Value::Null),
        remove: signal(None),
    };
    let pending = signal(None::<String>);
    let checked = signal(true);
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
        checked.set(s.data["allowChatRosterEdit"] != false);
        if let Some(op) = pending.get_untracked() {
            if s.saved.as_ref() == Some(&op) {
                pending.set(None);
                draft.open.set(false);
                draft.remove.set(None);
            } else if s.error.is_some() {
                pending.set(None);
            }
        }
    });
    let submit: Submit = Rc::new(move |base, edit| {
        if pending.get_untracked().is_some() {
            return;
        }
        if let Some(sender) = &send {
            if edit.is_null() {
                (sender.0)(AppCommand::BotRoster(ws.clone(), None));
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
            pending.set(Some(op));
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
        .rounded(px(12.))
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
                            view()
                                .h(px(28.))
                                .flex_shrink_0()
                                .px(px(10.))
                                .rounded(px(8.))
                                .bg(p.control_fill)
                                .flex_row()
                                .gap(px(4.))
                                .items_center()
                                .cursor_pointer()
                                .label("添加")
                                .hover(move |s| s.bg(p.control_hover))
                                .on_press(move || {
                                    if !draft.open.get_untracked()
                                        && live.get_untracked().data["revision"].is_u64()
                                    {
                                        draft.start(
                                            &Value::Null,
                                            &add_catalog,
                                            live.get_untracked().data,
                                        )
                                    }
                                })
                                .child(peer_icon(PeerIconName::Plus, 11., p.graphite_soft))
                                .child(
                                    text("添加")
                                        .whitespace_nowrap()
                                        .text_size(px(12.))
                                        .text_color(p.graphite_base),
                                ),
                        ),
                )
                .child(
                    text("本 Bot 专属，派发子 Agent 时按任务特征自动选派，不影响其他 Bot")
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
                .rounded(px(8.))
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
                            checked.set(data["allowChatRosterEdit"] != false);
                            if data["revision"].is_u64() {
                                toggle(data, json!({"action":"setEditAllowed","allowed":v}))
                            }
                        }),
                    )
                    .label("允许对话修改点名册"),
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
                )
            },
        ))
        .child(dynamic(move || {
            let RosterState { data, error, .. } = live.get();
            let mut col = view().w_full().flex_col().gap(px(8.));
            if let Some(e) = error {
                let retry = submit.clone();
                col = col
                    .child(text(e).text_size(px(12.)).text_color(p.state_warn))
                    .child(secondary_button(theme, "重新读取", None, move || {
                        retry(Value::Null, Value::Null)
                    }));
            }
            if draft.open.get() && draft.base.with(|b| b["revision"] != data["revision"]) {
                col = col.child(secondary_button(
                    theme,
                    "已核对新值，保留草稿",
                    None,
                    move || draft.base.set(live.get_untracked().data),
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
                let (kind, manifest, model, effort) =
                    resolve_capsule_summary(&catalog, Some(&b), strings);
                let label = if effort.is_empty() {
                    model
                } else {
                    format!("{model} · {effort}")
                };
                let color = if row["available"] == true {
                    p.state_success
                } else {
                    p.state_warn
                };
                let status = match row["state"].as_str() {
                    Some("ready") => "已就绪 · 自动可派",
                    Some("connected") => "已连接 · 自动可派",
                    Some("login_required") => "未登录 · 暂不盲派",
                    Some("offline") => "离线 · 暂不可派",
                    Some("ROSTER_MODEL_INVALID") => "模型不可用 · 请重新选择",
                    _ => "暂不可派 · 请检查引擎",
                };
                let current = row.clone();
                let cat = catalog.clone();
                let remove = submit.clone();
                let footer = view()
                    .w_full()
                    .items_center()
                    .flex_row()
                    .gap(px(6.))
                    .child(view().w(px(6.)).h(px(6.)).rounded(px(3.)).bg(color))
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
                        }))
                } else {
                    let target = id.clone();
                    footer
                        .child(
                            secondary_button(theme, "编辑", None, move || {
                                if !draft.open.get_untracked() {
                                    draft.start(&current, &cat, live.get_untracked().data)
                                }
                            })
                            .h(px(24.)),
                        )
                        .child(
                            secondary_button(theme, "移除", None, move || {
                                if !draft.open.get_untracked() {
                                    draft.base.set(live.get_untracked().data);
                                    draft.remove.set(Some(target.clone()))
                                }
                            })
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
                        .rounded(px(10.))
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
                                        .rounded(px(10.))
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
pub(crate) fn receipt(theme: Signal<FrostTheme>, name: &str, r: &Value) -> View {
    let p = theme.get().palette();
    let item = &r["item"];
    let verb = match r["action"].as_str() {
        Some("add") => "新增",
        Some("remove") => "移除",
        _ => "修改",
    };
    let model = field(item, "modelId");
    let effort = match item["reasoningEffort"].as_str() {
        Some("high") => "高",
        Some("medium") => "中",
        Some("low") => "低",
        Some(v) => v,
        None => "",
    };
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
                model.split("::").last().unwrap_or_default(),
                effort
            ))
            .text_color(p.graphite_soft)
            .text_size(px(12.)),
        )
}
