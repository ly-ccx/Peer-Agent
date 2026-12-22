use crate::{
    state::{AppCommand, RuntimeBridge},
    ui::{
        controls::{primary_button, raised_section_card, secondary_button},
        i18n::UiStrings,
        runtime_fields::RuntimeFields,
        theme::{FONT_SIZE_BODY, FONT_SIZE_META, FrostTheme},
    },
};
use nsh_core::{geometry::px, prelude::*};
use std::sync::Arc;
pub(crate) fn pending(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    ws: String,
    session: Option<String>,
) -> impl IntoElement {
    let fields = use_context::<RuntimeFields>();
    let bridge = use_context::<Arc<RuntimeBridge>>();
    let rows = computed(move || {
        fields.and_then(|f| {
            f.live.with(|s| {
                s.conversations
                    .get(&ws)
                    .map(|c| (ws.clone(), c.pending.clone()))
            })
        })
    });
    dynamic(move || {
        let b = bridge.clone()?;
        let (ws, rows) = rows.get()?;
        let mut list = view().w_full().flex_col().gap(px(6.));
        let mut any = false;
        for row in rows.iter().filter(|r| {
            session
                .as_ref()
                .is_none_or(|sid| !sid.is_empty() && sid == &r.session)
        }) {
            any = true;
            list = list.child(approval_card(theme, strings, &b, &ws, row));
        }
        any.then(|| {
            nsh_core::element::scroll()
                .max_h(px(290.))
                .w_full()
                .child(list)
        })
    })
}

pub(crate) fn approval_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    b: &Arc<RuntimeBridge>,
    ws: &str,
    row: &crate::state::approvals::Pending,
) -> nsh_core::element::View {
    let mut actions = view().flex_row().flex_wrap().gap(px(6.));
    let busy = signal(false);
    for decision in &row.actions {
        let label = match decision.as_str() {
            "allow_once" => strings.approve_once,
            "allow_always" => strings.approve_always,
            "confirm" => strings.confirm_obligation,
            "deny" | "revoke" => strings.deny_action,
            _ => continue,
        };
        let (b, row, action, id) = (b.clone(), row.clone(), decision.clone(), ws.to_owned());
        let click = move || {
            if busy.get_untracked() {
                return;
            }
            busy.set(true);
            let (b, row, action, id) = (b.clone(), row.clone(), action.clone(), id.clone());
            spawn(async move {
                let path = if row.upload && action == "allow_once" {
                    let Ok(Some(paths)) =
                        pick_paths(nsh_core::file_dialog::OpenDialog::files()).await
                    else {
                        let _ = busy.try_set(false);
                        return;
                    };
                    paths.first().and_then(|p| p.to_str()).map(str::to_owned)
                } else {
                    None
                };
                b.send_worker_command(AppCommand::ResolveApproval {
                    id,
                    row,
                    action,
                    path,
                });
                nsh_core::element::timer(std::time::Duration::from_secs(3)).await;
                let _ = busy.try_set(false);
            });
        };
        actions = if matches!(decision.as_str(), "allow_once" | "confirm") {
            actions.child(primary_button(theme, label, None, click))
        } else {
            actions.child(secondary_button(theme, label, None, click))
        };
    }
    let p = theme.get().palette();
    view().child(
        raised_section_card(theme)
            .w_full()
            .flex_col()
            .p(px(12.))
            .gap(px(6.))
            .child(
                text(if row.obligation {
                    strings.obligation_heading
                } else {
                    strings.approval_heading
                })
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
            )
            .child(
                text(row.title.clone())
                    .text_size(px(FONT_SIZE_BODY))
                    .text_color(p.graphite_base),
            )
            .child(
                text(row.review.clone())
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
            )
            .child(actions),
    )
}
