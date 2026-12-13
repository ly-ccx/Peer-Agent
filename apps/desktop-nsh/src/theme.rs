use nsh_core::prelude::*;
pub const fn tone(a: u32, b: u32) -> AdaptiveColor {
    AdaptiveColor {
        light: rgb(a).to_hsla(),
        dark: rgb(b).to_hsla(),
    }
}
pub const INK: AdaptiveColor = tone(0x282825, 0xf2f1ee);
pub const SOFT: AdaptiveColor = tone(0x62625f, 0xaaa9a5);
pub const PAPER: AdaptiveColor = tone(0xffffff, 0x222224);
pub const WASH: AdaptiveColor = tone(0xf3f3f0, 0x303033);
pub const LINE: AdaptiveColor = tone(0xe5e5df, 0x3e3e41);

pub fn keyboard_ring(s: nsh_core::element::StyleRefinement) -> nsh_core::element::StyleRefinement {
    let mut c = tone(0x2f3437, 0xd8dce2);
    c.light.a = 0.55;
    c.dark.a = 0.60;
    s.outline(px(1.5)).outline_offset(px(2.)).outline_color(c)
}

#[test]
fn diff_palette_meets_aa_on_every_row() {
    fn lum(c: u32) -> f64 {
        let channel = |shift: u32| {
            let n = ((c >> shift) & 255) as f64 / 255.;
            if n <= 0.04045 {
                n / 12.92
            } else {
                ((n + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
    for (backgrounds, foregrounds) in [
        (
            [0xf5f5f5, 0xe6f4e9, 0xfcebeb],
            [
                0x156f39, 0xb3261e, 0x6639ba, 0x525860, 0x0550ae, 0x0f6258, 0x8a4500, 0x282825,
            ],
        ),
        (
            [0x1e2022, 0x2a3a30, 0x3d292c],
            [
                0x6cd490, 0xf094a4, 0xc9a4ff, 0xa8b0b9, 0x8bc4ff, 0x9fd68a, 0xf5b27a, 0xf2f1ee,
            ],
        ),
    ] {
        for b in backgrounds {
            for f in foregrounds {
                let (x, y) = (lum(b), lum(f));
                assert!((x.max(y) + 0.05) / (x.min(y) + 0.05) >= 5.0, "{f:x}/{b:x}");
            }
        }
    }
}
