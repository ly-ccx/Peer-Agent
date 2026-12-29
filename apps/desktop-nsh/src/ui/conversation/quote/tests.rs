use super::*;
use crate::{
    state::{
        History,
        reads::{Read, Window},
    },
    rpc::ConversationMessage,
};
use nsh_core::{geometry::size, element::element_ref};
use std::rc::Rc;

#[component]
fn QuotedPage() -> impl IntoElement {
    let rows = signal(History::<ConversationMessage>::default());
    let read = signal(Window::ready());
    let scope = signal("here".to_owned());
    let cursor = signal(Some("cursor".to_owned()));
    let found = signal(None::<String>);
    let count = signal(0usize);
    let anchor = element_ref();
    let source = locator(
        rows,
        anchor,
        found,
        scope,
        read,
        signal(true),
        cursor,
        Rc::new(move |before| {
            assert_eq!(before.as_deref(), Some("cursor"));
            count.update(|n| *n += 1);
            read.update(|v| v.older = Read::Pending(1));
        }),
        true,
    );
    let theme = signal(crate::ui::theme::FrostTheme::Paper);
    let action = |label: &'static str, f: Rc<dyn Fn()>| {
        crate::ui::controls::peer_pressable(theme, label, move || f())
            .test_id(label)
            .w_full()
            .h(px(28.))
            .child(text(label))
    };
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(action(
            "lookup",
            Rc::new(move || (source.jump)("input".into())),
        ))
        .child(action("cancel", source.cancel))
        .child(action(
            "switch",
            Rc::new(move || scope.set("another".into())),
        ))
        .child(action(
            "fail",
            Rc::new(move || read.update(|v| v.older = Read::Failed)),
        ))
        .child(action(
            "arrive",
            Rc::new(move || {
                rows.set(
                    [ConversationMessage {
                        id: "parent".into(),
                        input_id: Some("input".into()),
                        ..Default::default()
                    }]
                    .into_iter()
                    .collect(),
                );
                read.update(|v| v.older = Read::Confirmed);
            }),
        ))
        .child(view().element_ref(&anchor))
        .child(text(move || {
            format!("{} {}", count.get(), found.get().unwrap_or_default().len())
        }))
}
#[test]
fn retry_order_only_jumps_to_a_loaded_quoted_page_while_the_click_is_current() {
    for action in [None, Some("cancel"), Some("switch"), Some("fail")] {
        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<QuotedPage>());
        cfg.viewport = size(px(420.), px(340.));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.first_render().unwrap();
        app.press("id:lookup").unwrap();
        app.wait_for("1 0").unwrap();
        if let Some(action) = action {
            app.press(&format!("id:{action}")).unwrap();
        }
        app.press("id:arrive").unwrap();
        app.wait(std::time::Duration::from_millis(55)).unwrap();
        app.wait_for(if action.is_some() { "1 0" } else { "1 6" })
            .unwrap();
    }
}
