//! Cached RGBA sprites. Only image placement and opacity change during flow.
use super::theme::FrostTheme;
use nsh_core::time::{Instant, now};
use nsh_core::{
    color::Hsla,
    element::{AnimatedValue, Animation, Easing, ImageSrc, Timing, View, animated_value, image},
    geometry::Percentage as Fr,
    prelude::*,
};
use std::time::Duration;

pub const STYLES: [&str; 4] = ["bot", "sky", "frost", "none"];
// The concept's “soft 70%” scales the pigment, never the opaque paper.
// The same coefficient applies to still light and to all breathing layers.
const SOFT_INK: f32 = 0.68;
const IDLE_AFTER: Duration = Duration::from_secs(20);
type Palette = (bool, u32, usize);
type Sprites = [ImageSrc; 4];
#[derive(Clone, Copy)]
pub struct Ambient {
    pub prefs: Signal<(usize, bool)>,
    last: Signal<Instant>,
    previous: Signal<Option<(Palette, Sprites)>>,
    phase: Signal<f64>,
    idle: Signal<bool>,
}
impl Ambient {
    pub fn new(prefs: (usize, bool)) -> Self {
        Self {
            prefs: signal(prefs),
            last: signal(now()),
            idle: signal(false),
            previous: signal(None),
            phase: signal(0.),
        }
    }
    pub fn wake(self) {
        self.last.set(now());
        if self.idle.get_untracked() {
            self.idle.set(false);
        }
    }
}
fn moving(prefs: (usize, bool), active: bool, reduced: bool, idle: Duration, busy: bool) -> bool {
    prefs.0 != 3 && prefs.1 && active && !reduced && (busy || idle < IDLE_AFTER)
}
fn palette((dark, rgb, style): Palette) -> [Hsla; 4] {
    let hue = match style {
        1 => 0.579,
        2 => 0.61,
        _ => Hsla::from(nsh_core::color::rgb(rgb)).h,
    };
    let s = match (dark, style) {
        (_, 2) => 0.15,
        (true, _) => 0.42,
        _ => 0.68,
    };
    let ink = |offset: f32, l: f32, s: f32| Hsla {
        h: (hue + offset).rem_euclid(1.),
        l,
        s,
        a: 1.,
    };
    if dark {
        [
            ink(0., 0.36, s),
            ink(0.046, 0.39, s),
            ink(-0.038, 0.35, s),
            ink(0., 0.079, 0.17),
        ]
    } else {
        [
            ink(0., 0.823, s),
            ink(0.045, 0.865, s),
            ink(-0.04, 0.89, s),
            ink(0., 1., 0.),
        ]
    }
}
fn sprite(color: Hsla, seed: u32) -> ImageSrc {
    let rgb = color.to_rgb();
    let mut pixels = Vec::with_capacity(128 * 128 * 4);
    let mut rand = seed + 1;
    for y in 0..128 {
        for x in 0..128 {
            let a = (x as f32 - 63.5) / 64.;
            let b = (y as f32 - 63.5) / 64.;
            let u = a + 0.26 * b * (1. - a * a);
            let v = b - 0.19 * u * u;
            let t = (1. - u * u - v * v).clamp(0., 1.);
            rand = rand.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = ((rand >> 24) as f32 - ((rand >> 16) & 255) as f32) / 255.;
            let alpha = (255. * t * t * t + noise + 0.5) as u8;
            pixels.extend_from_slice(&[
                (rgb.r * 255.) as u8,
                (rgb.g * 255.) as u8,
                (rgb.b * 255.) as u8,
                alpha,
            ]);
        }
    }
    ImageSrc::rgba(128, 128, pixels)
}
fn bake(key: Palette) -> Sprites {
    let colors = palette(key);
    std::array::from_fn(|i| sprite(colors[i], i as u32))
}
// A shared elapsed time survives focus pauses and changes of speed. The five
// native loops use bounded, normalized positions, including after long runs.
type Clocks = [AnimatedValue; 5];
fn period(i: usize) -> f64 {
    24. + 2. * i as f64
}
fn position(elapsed: f64, i: usize) -> f32 {
    (elapsed / period(i)).fract() as f32
}
fn orbit(i: usize) -> ([f32; 65], [f32; 65], [f32; 65]) {
    // At most 0.044pt error on the longest axis. Interpolate across a
    // closed circle so wrapping the clock introduces no visible seam.
    let t = std::array::from_fn(|n| n as f32 / 64.);
    let xy = t.map(|u| (std::f32::consts::TAU * u.fract() + 2.1 * i as f32).sin_cos());
    (t, xy.map(|v| v.0), xy.map(|v| v.1))
}

fn drive(ctx: Ambient, clocks: Clocks, busy: bool) {
    let start = now();
    let elapsed = ctx.phase.get_untracked();
    let speed = if busy { 1.7 } else { 1. };
    for (i, clock) in clocks.into_iter().enumerate() {
        let from = position(elapsed, i);
        clock.set(from);
        // Only the decorative drift has a lower frame-rate preference.
        let timing =
            Timing::new((period(i) * 1000. / speed) as f32, Easing::Linear).frame_rate(30.);
        let anim = Animation::timing(&clock, from + 1., timing).looped(None);
        drop(anim.start());
        cleanup(move || anim.stop());
    }
    cleanup(move || {
        ctx.phase
            .try_set(elapsed + now().saturating_duration_since(start).as_secs_f64() * speed);
    });
    if !busy {
        // A single sleep follows the idle deadline. Pointer movement does
        // not restart animation graphs or continuously allocate new timers.
        let job = spawn(async move {
            loop {
                let since = now().saturating_duration_since(ctx.last.get_untracked());
                let remaining = IDLE_AFTER.saturating_sub(since);
                if remaining.is_zero() {
                    ctx.idle.set(true);
                    break;
                }
                nsh_core::element::timer(remaining).await;
            }
        });
        cleanup(move || job.cancel());
    }
}

fn clouds(key: Palette, sprites: Sprites, empty: bool, clocks: Clocks) -> View {
    let mut layer = view().absolute().inset_0();
    // Keep the color behind the centered welcome screen. With history,
    // anchor the strongest color at the window floor, independent of the dock.
    let offset = if empty { -0.14 } else { 0.14 };
    for (i, (x, y, w, h, strength)) in [
        (0.49, 0.92 + offset, 1.92, 1.10, 0.79),
        (0.85, 0.77 + offset, 1.31, 0.95, 0.66),
        (0.19, 0.85 + offset, 1.1, 0.88, 0.59),
        (0.39, 0.79 + offset, 0.95, 0.59, 0.54),
        (0.87, 0.04, 0.88, 0.54, 0.26),
    ]
    .into_iter()
    .enumerate()
    {
        let strength = if key.0 && i != 3 {
            strength * 0.43
        } else {
            strength
        };
        let src = sprites[if i == 4 { 2 } else { i }].clone();
        // Layout stays fixed. Only the native transform and opacity graph moves.
        let (t, sin, cos) = orbit(i);
        let phase = clocks[i].modulo(1.);
        let a = phase.interpolate(&t, &sin);
        let b = phase.interpolate(&t, &cos);
        let base_left = Fr(x - w * 0.5);
        let base_top = Fr(y - h * 0.5);
        let base_w = Fr(w);
        let base_h = Fr(h);
        layer = layer.child(
            image(src)
                .object_fit(nsh_core::ResizeMode::Stretch)
                .absolute()
                .left(base_left)
                .top(base_top)
                .w(base_w)
                .h(base_h)
                .origin_center()
                .bind_translate_x(&b.mul(36.))
                .bind_translate_y(&a.mul(22.))
                .bind_transform(nsh_core::TransformKind::ScaleX, &a.mul(0.081).add(1.))
                .bind_transform(nsh_core::TransformKind::ScaleY, &b.mul(0.065).add(1.))
                .bind_opacity(&b.mul(0.09).add(0.91).mul(SOFT_INK * strength)),
        );
    }
    layer
}
pub fn stage(
    theme: Signal<FrostTheme>,
    color: &str,
    empty: Memo<bool>,
    busy: Signal<bool>,
) -> View {
    let Some(ctx) = use_context::<Ambient>() else {
        return view().absolute();
    };
    let rgb = u32::from_str_radix(color.trim_start_matches('#'), 16).unwrap_or_default();
    let elapsed = ctx.phase.get_untracked();
    let clocks: Clocks = std::array::from_fn(|i| animated_value(position(elapsed, i)));
    ctx.wake();
    let active = computed(move || {
        nsh_core::element::desktop::window_state()
            .is_some_and(|w| w.visible && w.focused && !w.minimized)
            && !super::motion::reduced()
    });
    effect(move || {
        let running = busy.get();
        if moving(
            ctx.prefs.get(),
            active.get(),
            false,
            if ctx.idle.get() {
                IDLE_AFTER
            } else {
                Duration::ZERO
            },
            running,
        ) {
            drive(ctx, clocks, running);
        }
    });
    view()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .pointer_events(nsh_core::PointerEvents::None)
        .bg(move || super::theme::ink_base(theme.get()))
        .child(dynamic(move || {
            let (style, flow) = ctx.prefs.get();
            let key = (theme.get().is_dark(), rgb, style);
            let prev = ctx.previous.get_untracked();
            if style == 3 {
                ctx.previous.set(None);
                return view();
            }
            let sprites = match &prev {
                Some((k, sprites)) if *k == key => sprites.clone(),
                _ => {
                    let sprites = bake(key);
                    ctx.previous.set(Some((key, sprites.clone())));
                    sprites
                }
            };
            let current = clouds(key, sprites, empty.get(), clocks);
            if let Some((old, prior)) = prev.filter(|(k, _)| *k != key)
                && flow
                && active.get_untracked()
            {
                let mix = animated_value(0.);
                let ended = signal(false);
                effect(move || {
                    if ended.get_untracked() {
                        return;
                    }
                    if active.get() {
                        super::motion::run(mix, 1., 525., Easing::Linear, move || ended.set(true));
                    } else {
                        mix.set(1.);
                        ended.set(true);
                    }
                });
                let background = clouds(old, prior, empty.get(), clocks)
                    .bind_opacity(&mix.mul(-1.).add(1.))
                    .style_with(move |s| if ended.get() { s.hidden() } else { s });
                return view()
                    .absolute()
                    .inset_0()
                    .child(background)
                    .child(current.bind_opacity(&mix));
            }
            current
        }))
}
#[test]
fn motion_limits() {
    for (p, a, r, t, b, want) in [
        ((0, true), true, false, 19, false, true),
        ((0, true), true, false, 20, false, false),
        ((0, true), true, false, 20, true, true),
        ((3, true), true, false, 0, true, false),
        ((0, false), true, false, 0, true, false),
        ((0, true), false, false, 0, true, false),
        ((0, true), true, true, 0, true, false),
    ] {
        assert_eq!(moving(p, a, r, Duration::from_secs(t), b), want)
    }
    for dark in [true, false] {
        for color in [0, 123456, 16777215] {
            for style in 0..3 {
                let p = palette((dark, color, style));
                for ink in &p[..3] {
                    assert!(ink.s <= if dark { 0.42 } else { 0.68 });
                    assert_eq!(ink.l < 0.5, dark);
                }
            }
        }
    }
}

#[test]
fn closed_orbits_match_the_original_trajectory() {
    for i in 0..5 {
        let (t, sin, cos) = orbit(i);
        assert_eq!((sin[0], cos[0]), (sin[64], cos[64]));
        for n in 0..64 {
            let u = (t[n] + t[n + 1]) * 0.5;
            let (a, b) = (u * std::f32::consts::TAU + 2.1 * i as f32).sin_cos();
            assert!((a - (sin[n] + sin[n + 1]) * 0.5).abs() * 22. < 0.027);
            assert!((b - (cos[n] + cos[n + 1]) * 0.5).abs() * 36. < 0.044);
            assert_eq!(position(period(i) * (9999. + u as f64), i), u);
        }
    }
}

#[test]
fn drift_pauses_at_the_sampled_phase_and_sleeps_after_the_last_wake() {
    #[component]
    fn AmbientHost() -> impl IntoElement {
        let ctx = Ambient::new((0, true));
        let clocks: Clocks = std::array::from_fn(|_| animated_value(0.));
        effect(move || {
            if !nsh_core::element::reduce_motion() && !ctx.idle.get() {
                drive(ctx, clocks, false);
            }
        });
        view()
            .child(view().bind_translate_x(&clocks[0]).child(text("orb")))
            .child(view().on_press(move || ctx.wake()).child(text("wake")))
            .child(text(move || {
                format!("{} {:.1}", ctx.idle.get(), ctx.phase.get())
            }))
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<AmbientHost>());
    cfg.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    cfg.environment.reduce_motion = false;
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.pause_clock().unwrap();
    app.first_render().unwrap();
    app.run_for(Duration::from_secs(1)).unwrap();
    app.set_environment("pause", |e| e.reduce_motion = true)
        .unwrap();
    assert!(app.shows("false 1.0"), "{:?}", app.screen().texts());
    app.fast_forward(Duration::from_secs(5)).unwrap();
    app.set_environment("resume", |e| e.reduce_motion = false)
        .unwrap();
    app.press("wake").unwrap();
    app.fast_forward(Duration::from_secs(18)).unwrap();
    assert!(app.shows("false 1.0"));
    app.fast_forward(Duration::from_secs(2)).unwrap();
    assert!(app.shows("true 21.0"), "{:?}", app.screen().texts());
    app.press("wake").unwrap();
    app.run_for(Duration::from_millis(500)).unwrap();
    app.set_environment("pause again", |e| e.reduce_motion = true)
        .unwrap();
    assert!(app.shows("false 21.5"), "{:?}", app.screen().texts());
}
