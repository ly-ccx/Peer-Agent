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
