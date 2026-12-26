//! Native port of v0.1.0 BrandStartupLoader. brand_startup.d is the verbatim
//! output of brandStartupReveal.ts buildCatSilhouettePath() with no arguments.
use super::{controls::primary_button, theme::FrostTheme};
use crate::state::{RuntimeBridge, RuntimeSnapshot};
use nsh_core::{
    canvas::{FillRule, svg_path},
    element::{Painter, canvas, reduce_motion},
    geometry::px,
    prelude::*,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(test)]
thread_local! { static TIMERS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
const CAT: &str = include_str!("brand_startup.d");
const INTRO: f32 = 560.;
const REVEAL: f32 = 680.;
const BOUNCE: [(f32, f32, f32, f32); 6] = [
    (0., 0.08, 0.08, 14.),
    (0.26, 0.90, 1.18, -6.),
    (0.46, 1.16, 0.86, 3.),
    (0.65, 0.94, 1.07, -2.),
    (0.82, 1.03, 0.975, 1.),
    (1., 1., 1., 0.),
];

fn standard(t: f32) -> f32 {
    // CSS cubic-bezier(.4,0,.2,1).
    let (mut a, mut b) = (0., 1.);
    for _ in 0..14 {
        let x = (a + b) * 0.5;
        if x * (1.2 + x * (-1.8 + 1.6 * x)) < t {
            a = x
        } else {
            b = x
        }
    }
    a * a * (3. - 2. * a)
}
fn pose(ms: f32, base: f32) -> (f32, f32, f32, f32) {
    let t = ms / INTRO;
    for pair in BOUNCE.windows(2) {
        let (a, x, y, d) = pair[0];
        let (b, u, v, e) = pair[1];
        if t <= b {
            let k = (t - a) / (b - a);
            return (
                x + k * (u - x),
                y + k * (v - y),
                d + k * (e - d),
                (t / 0.26).min(1.),
            );
        }
    }
    let p = ((ms - INTRO) / 1100.) % 2.;
    let k = if p < 1. {
        standard(p)
    } else {
        1. - standard(p - 1.)
    };
    (1. + 0.03 * k, 1. - 0.025 * k, 9. * base * 0.025 * k, 1.)
}
fn cubic(t: f32) -> f32 {
    let x = t.clamp(0., 1.);
    if x < 0.5 {
        4. * x.powi(3)
    } else {
        1. - 4. * (1. - x).powi(3)
    }
}
fn fade(t: f32) -> f32 {
    (1. - t.clamp(0., 1.)).powi(3)
}
fn paint(theme: FrostTheme, (w, h): (f32, f32), ms: f32, reveal: Option<f32>) -> Painter {
    let p = theme.palette();
    let base = (w * 0.18).clamp(128., 176.) / 200.;
    let (cx, cy) = (w * 0.5, h * 0.5 + 11. * base);
    let painter = Painter::new();
    if let Some(t) = reveal {
        let target = (((cx.hypot(cy) * 1.25) / (44. * base)).ceil()).max(32.);
        let u = ((t - 0.18) / 0.82).clamp(0., 1.);
        let (sx, sy) = if t < 0.18 {
            let k = cubic(t / 0.18);
            (1. - 0.08 * k, 1. - 0.16 * k)
        } else {
            let s = 0.88 * (target / 0.88).powf(u * (0.55 + 0.45 * u));
            let k = 0.045 * fade(u / 0.24);
            (s * (1. + k), s * (1. - k))
        };
        let rim = 0.55
            * (std::f32::consts::PI * ((u - 0.03) / 0.65).clamp(0., 1.))
                .sin()
                .max(0.);
        // Outer rectangle in cat coordinates. NSH paints the even-odd aperture
        // over the actual mounted workspace, without allocating a frame bitmap.
        let cutout = svg_path(&format!(
            "M -{r} -{r} H {r} V {r} H -{r} Z {CAT}",
            r = 4. * w.max(h)
        ));
        return painter
            .translate(cx, cy)
            .scale(base * sx, base * sy)
            .fill_color(p.chrome_canvas)
            .global_alpha(cubic(t / 0.18) * fade((u - 0.92) / 0.08))
            .fill_path(&cutout, FillRule::EvenOdd)
            .global_alpha(0.44 * fade((u - 0.06) / 0.26))
            .fill_svg(CAT)
            .fill_color(p.graphite_base)
            .global_alpha(1. - cubic((u - 0.01) / 0.18))
            .fill_svg(CAT)
            .stroke_color(p.graphite_fade)
            .global_alpha(rim * 0.44)
            .line_width(1.6 * sx.sqrt().min(3.5) / (base * sx))
            .stroke_svg(CAT);
    }
    let (sx, sy, dy, alpha) = pose(ms, base);
    painter
        .translate(cx, cy + dy)
        .scale(base * sx, base * sy)
        .fill_color(p.graphite_base)
        .global_alpha(alpha)
        .fill_svg(CAT)
}

#[derive(Clone, Copy)]
pub(super) struct Startup {
    pub ready: Memo<bool>,
    finished: Signal<bool>,
}
impl Startup {
    pub fn skip(self) {
        if self.ready.get_untracked() {
            self.finished.set(true);
        }
    }
    pub fn new(snapshot: Signal<RuntimeSnapshot>) -> Self {
        let ready = computed(move || snapshot.with(|s| s.ready));
        Self {
            ready,
            finished: signal(false),
        }
    }
    pub fn overlay(
        self,
        theme: Signal<FrostTheme>,
        snapshot: Signal<RuntimeSnapshot>,
        bridge: Arc<RuntimeBridge>,
    ) -> impl IntoElement {
        let error =
            computed(move || snapshot.with(|s| if s.ready { None } else { s.last_error.clone() }));
        let still = computed(move || {
            reduce_motion() || super::surface_effects::capture() || error.get().is_some()
        });
        let size = signal((1280., 860.));
        let clock = signal((INTRO, None::<f32>));
        let start = Instant::now();
        effect(move || {
            if self.finished.get() {
                return;
            }
            let ready = self.ready.get();
            if still.get() {
                clock.set((INTRO, None));
                if ready {
                    self.finished.set(true)
                }
                return;
            }
            let reveal_at = (start.elapsed().as_secs_f32() * 1000.).max(INTRO);
            let tick = move || {
                let ms = start.elapsed().as_secs_f32() * 1000.;
                if ready && ms >= reveal_at + REVEAL {
                    self.finished.set(true);
                    return;
                }
                clock.set((
                    ms,
                    (ready && ms >= reveal_at).then_some((ms - reveal_at) / REVEAL),
                ));
            };
            tick();
            let task = set_interval(Duration::from_millis(16), tick);
            #[cfg(test)]
            TIMERS.set(TIMERS.get() + 1);
            cleanup(move || {
                task.cancel();
                #[cfg(test)]
                TIMERS.set(TIMERS.get() - 1);
            });
        });
        when(
            move || !self.finished.get(),
            move || {
                let b = bridge.clone();
                view()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w_full()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                        size.set((b.size.width.0, b.size.height.0))
                    })
                    .on_press_down(move || self.skip())
                    .child(dynamic(move || {
                        let theme = theme.get();

                        // Clear has no extra neutral veil. The cat and label stay opaque.
                        // Keep both silhouettes legible when AppKit flattens Clear in inactive windows.
                        let opacity = if super::surface_effects::SurfaceEffectPolicy::current(theme)
                            .glass()
                        {
                            if theme.is_dark() { 0.6 } else { 0.36 }
                        } else {
                            1.
                        };
                        super::surface_effects::startup_material(theme).style_with(move |s| {
                            s.opacity(
                                opacity * (1. - cubic(clock.get().1.unwrap_or_default() / 0.42)),
                            )
                        })
                    }))
                    .child(
                        canvas(move || {
                            let (ms, t) = clock.get();
                            paint(theme.get(), size.get(), ms, t)
                        })
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .w_full()
                        .h_full(),
                    )
                    .child(dynamic(move || {
                        let zh = snapshot.with(|s| s.locale.starts_with("zh"));
                        let msg = error.get();
                        let label = msg.clone().unwrap_or_else(|| {
                            if zh {
                                "正在启动…".into()
                            } else {
                                "Starting…".into()
                            }
                        });
                        let retry = b.clone();
                        view()
                            .absolute()
                            .left(px(0.))
                            .w_full()
                            .top(px(size.get().1 * 0.5 + 72.))
                            .items_center()
                            .flex_col()
                            .gap(px(12.))
                            .opacity(move || {
                                if clock.with(|(_, t)| t.is_some()) {
                                    0_f32
                                } else {
                                    1_f32
                                }
                            })
                            .child(
                                text(label)
                                    .text_size(px(12.))
                                    .text_color(move || theme.get().palette().graphite_base),
                            )
                            .when(msg.is_some(), |v| {
                                v.child(
                                    primary_button(
                                        theme,
                                        if zh {
                                            "重试连接"
                                        } else {
                                            "Retry connection"
                                        },
                                        None,
                                        move || retry.start_core_worker(),
                                    )
                                    .self_center(),
                                )
                            })
                    }))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        state::apply_wave1_verification_fixture,
        ui::shell::{ShellProps, peer_shell_with_bridge},
    };
    use nsh_core::geometry::Size;
    use std::sync::OnceLock;

    #[test]
    fn boot_hides_empty_shell_then_releases_clock_and_restores_split() {
        static B: OnceLock<Arc<RuntimeBridge>> = OnceLock::new();
        let bridge = B.get_or_init(RuntimeBridge::new_isolated);
        #[component]
        fn BootShell() -> impl IntoElement {
            peer_shell_with_bridge(ShellProps::default(), B.get().unwrap().clone())
        }
        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<BootShell>());
        config.viewport = Size::new(px(1280.), px(860.));
        let started = std::time::Instant::now();
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.wait_for("正在启动…").unwrap();
        let boot = started.elapsed();
        assert!(!app.shows("尚无机器人") && !app.shows("选择一位机器人开始协作"));
        assert!(TIMERS.get() <= 1);
        bridge.update_snapshot(|s| s.last_error = Some("连接超时".into()));
        app.wait_for("重试连接").unwrap();
        assert_eq!(TIMERS.get(), 0);
        bridge.update_snapshot(|s| s.last_error = None);
        app.wait_for("正在启动…").unwrap();
        let retry = started.elapsed();
        bridge.update_snapshot(|s| {
            apply_wave1_verification_fixture(s);
            s.connected = true;
            s.ready = true;
        });
        let ready = started.elapsed();
        let gone = app.wait_for_gone("正在启动…", Duration::from_secs(4));
        eprintln!(
            "startup headless boot={boot:?} retry={retry:?} ready={ready:?} wait={:?} gone={}",
            started.elapsed() - ready,
            gone.is_ok()
        );
        gone.unwrap();
        app.wait_for("展开为全宽").unwrap();
        assert_eq!(TIMERS.get(), 0);
        assert!(app.shows("Peer"));
        app.press("展开为全宽").unwrap();
        app.wait_for("还原分栏").unwrap();
        app.press("还原分栏").unwrap();
        app.wait_for("展开为全宽").unwrap();
        assert_eq!(TIMERS.get(), 0);
    }
}
