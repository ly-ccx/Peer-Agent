use super::{
    shell_wave4::SettingsDispatch,
    theme::{FrostTheme, SHELL_GAP, SIDEBAR_WIDTH, WORK_PANEL_WIDTH},
};
use crate::state::AppCommand;
use nsh_core::{element::View, geometry::px, prelude::*};

#[derive(Clone, Copy)]
pub(crate) struct Columns {
    pub window: Signal<f32>,
    preferred: Signal<[f32; 2]>,
}
const DEFAULT: [f32; 2] = [SIDEBAR_WIDTH, WORK_PANEL_WIDTH];
impl Columns {
    fn defaults() -> Self {
        Self {
            window: signal(1280.),
            preferred: signal(DEFAULT),
        }
    }
    pub fn new(persisted: Signal<Option<[u16; 2]>>) -> Self {
        let columns = Self::defaults();
        effect(move || {
            if let Some(widths) = persisted.get() {
                columns.preferred.set(widths.map(f32::from));
            }
        });
        columns
    }
    fn fit(self) -> [f32; 2] {
        let available = (self.window.get() - 430.).max(0.);
        let [l, r] = self.preferred.get();
        let left = l.clamp(220., 380.).min((available - 300.).max(0.));
        [left, r.clamp(300., 640.).min(available - left)]
    }
    pub fn left(self) -> f32 {
        self.fit()[0]
    }
    pub fn right(self) -> f32 {
        self.fit()[1]
    }
}
pub(crate) fn current() -> Columns {
    use_context().unwrap_or_else(Columns::defaults)
}

pub(crate) fn handle(columns: Columns, theme: Signal<FrostTheme>, left: bool) -> View {
    let idx = usize::from(!left);
    let initial = signal(DEFAULT);
    let hover = signal(false);
    let dragging = signal(false);
    let last = signal(None::<std::time::Instant>);
    let dispatch = use_context::<SettingsDispatch>();
    let update = move |e: &ResponderEvent| {
        let mut pair = initial.get_untracked();
        let dx = e.gesture.delta.x.0;
        pair[idx] = (pair[idx] + if left { dx } else { -dx })
            .clamp(
                if left { 220. } else { 300. },
                if left { 380. } else { 640. },
            )
            .min((columns.window.get_untracked() - 430. - pair[1 - idx]).max(0.));
        columns.preferred.set(pair);
    };
    view()
        .w(px(SHELL_GAP))
        .bg(move || super::surface_effects::panel_fill(theme.get(), false))
        .when(left, |v| v.border_r(px(0.5)))
        .when(!left, |v| v.border_l(px(0.5)))
        .border_color(move || theme.get().palette().hairline)
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .cursor(nsh_core::Cursor::ColResize)
        .label(if left {
            "Resize sidebar"
        } else {
            "Resize work panel"
        })
        .on_mouse_enter(move |_: &nsh_core::MouseEvent| hover.set(true))
        .on_mouse_leave(move |_: &nsh_core::MouseEvent| hover.set(false))
        .claim_touches(TouchClaim::on_start().ask(|r: &ClaimRequest| r.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            initial.set(columns.fit());
            dragging.set(true);
        })
        .on_responder_move(update)
        .on_responder_terminate(move |_: &ResponderEvent| {
            columns.preferred.set(initial.get_untracked());
            dragging.set(false);
        })
        .on_responder_release(move |e: &ResponderEvent| {
            dragging.set(false);
            if e.gesture.delta.x.0.abs() < 2. {
                if !last
                    .get_untracked()
                    .is_some_and(|t| t.elapsed().as_millis() < 450)
                {
                    last.set(Some(std::time::Instant::now()));
                    return;
                }
                columns.preferred.update(|v| v[idx] = DEFAULT[idx]);
            } else {
                update(e);
            }
            last.set(None);
            if let Some(d) = &dispatch {
                (d.0)(AppCommand::SaveColumns(
                    columns.preferred.get_untracked().map(|v| v.round() as u16),
                ));
            }
        })
        .child(
            view()
                .w(px(3.))
                .h(px(80.))
                .rounded(px(super::theme::RADIUS_PILL))
                .bg(move || {
                    theme
                        .get()
                        .palette()
                        .graphite_soft
                        .opacity(if dragging.get() {
                            0.42
                        } else if hover.get() {
                            0.24
                        } else {
                            0.
                        })
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::geometry::point;
    #[component]
    fn Harness() -> impl IntoElement {
        let columns = Columns::defaults();
        let theme = signal(FrostTheme::Paper);
        view()
            .flex_row()
            .h(px(240.))
            .child(handle(columns, theme, true))
            .child(view().w(px(200.)).child(text(move || {
                format!("{:.0}/{:.0}", columns.left(), columns.right())
            })))
            .child(handle(columns, theme, false))
    }
    #[test]
    fn handles_capture_clamp_and_reset() {
        let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig::new(
            nsh_testing::windowed_root::<Harness>(),
        ))
        .unwrap();
        let left = "label:Resize sidebar";
        let right = "label:Resize work panel";
        app.wait_for("text:264/352").unwrap();
        app.drag(left, point(px(186.), px(30.)), Default::default())
            .unwrap();
        app.wait_for("text:380/352").unwrap();
        app.drag(right, point(px(-200.), px(0.)), Default::default())
            .unwrap();
        app.wait_for("text:380/470").unwrap();
        for label in [right, left] {
            for _ in 0..2 {
                app.drag(label, point(px(0.), px(0.)), Default::default())
                    .unwrap();
            }
        }
        app.wait_for("text:264/352").unwrap();
    }
}
