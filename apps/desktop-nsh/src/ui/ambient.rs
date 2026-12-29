//! Cached RGBA sprites. Only image placement and opacity change during flow.
use super::theme::FrostTheme;
use nsh_core::{
    color::Hsla,
    element::{ImageSrc, View, image},
    geometry::Percentage as Fr,
    prelude::*,
};
use std::time::{Duration, Instant};

pub const STYLES: [&str; 4] = ["bot", "sky", "frost", "none"];
// The concept's “soft 70%” scales the pigment, never the opaque paper.
// The same coefficient applies to still light and to all breathing layers.
const SOFT_INK: f32 = 0.68;
type Palette = (bool, u32, usize);
type Sprites = [ImageSrc; 4];
#[derive(Clone, Copy)]
pub struct Ambient {
    pub prefs: Signal<(usize, bool)>,
    last: Signal<Instant>,
    previous: Signal<Option<(Palette, Sprites)>>,
    phase: Signal<f32>,
}
impl Ambient {
    pub fn new(prefs: (usize, bool)) -> Self {
        Self {
            prefs: signal(prefs),
            last: signal(Instant::now()),
            previous: signal(None),
            phase: signal(0.),
        }
    }
    pub fn wake(self) {
        self.last.set(Instant::now());
    }
}
fn moving(prefs: (usize, bool), active: bool, reduced: bool, idle: Duration, busy: bool) -> bool {
    prefs.0 != 3 && prefs.1 && active && !reduced && (busy || idle < Duration::from_secs(20))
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
fn clouds(key: Palette, sprites: Sprites, empty: bool, phase: Signal<f32>) -> View {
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
        // Keep layout geometry (left/top/w/h) static so the 75ms phase tick
        // drives GPU-only transform + opacity with zero Taffy relayout churn.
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
                .style_with(move |s| {
                    let theta = phase.get() * std::f32::consts::TAU / (24. + 2. * i as f32)
                        + 2.1 * i as f32;
                    let (a, b) = theta.sin_cos();
                    let sx = 1. + 0.081 * a;
                    let sy = 1. + 0.065 * b;
                    let tx = 36. * b;
                    let ty = 22. * a;
                    s.translate_x(nsh_core::geometry::px(tx))
                        .translate_y(nsh_core::geometry::px(ty))
                        .scale_x(sx)
                        .scale_y(sy)
                        .opacity(SOFT_INK * strength * (0.91 + 0.09 * b))
                }),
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
    let idle = signal(false);
    ctx.wake();
    effect(move || {
        let _ = ctx.last.get();
        idle.set(false);
    });
    let active = computed(move || {
        nsh_core::element::desktop::window_state()
            .is_some_and(|w| w.visible && w.focused && !w.minimized)
            && !super::motion::reduced()
    });
    effect(move || {
        let enabled = moving(
            ctx.prefs.get(),
            active.get(),
            false,
            if idle.get() {
                Duration::from_secs(20)
            } else {
                Duration::ZERO
            },
            busy.get(),
        );
        if !enabled {
            return;
        }
        let timer = set_interval(Duration::from_millis(75), move || {
            let running = busy.get_untracked();
            if !running && ctx.last.get_untracked().elapsed() >= Duration::from_secs(20) {
                idle.set(true);
                return;
            }
            ctx.phase
                .update(|p| *p += if running { 0.1275 } else { 0.075 });
        });
        cleanup(move || timer.cancel());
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
            let current = clouds(key, sprites, empty.get(), ctx.phase);
            if let Some((old, prior)) = prev.filter(|(k, _)| *k != key)
                && flow
                && active.get_untracked()
            {
                let start = Instant::now();
                let mix = signal(0f32);
                let job = set_interval(Duration::from_millis(75), move || {
                    mix.set((start.elapsed().as_secs_f32() / 0.525).min(1.))
                });
                let job = std::cell::RefCell::new(Some(job));
                effect(move || {
                    if (mix.get() >= 1. || !active.get())
                        && let Some(timer) = job.borrow_mut().take()
                    {
                        timer.cancel();
                        mix.set(1.);
                    }
                });
                return view()
                    .absolute()
                    .inset_0()
                    .child(
                        clouds(old, prior, empty.get(), ctx.phase).style_with(move |s| {
                            if mix.get() >= 1. {
                                s.hidden()
                            } else {
                                s.opacity(1. - mix.get())
                            }
                        }),
                    )
                    .child(current.style_with(move |s| s.opacity(mix.get())));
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
