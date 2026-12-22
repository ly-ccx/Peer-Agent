//! Pure-Rust ISO/IEC 18004 Byte-mode QR code encoder (Versions 1–40, EC Level L)
//! and native vector SVG renderer for ADR 155 mobile remote-access pairing.
//!
//! Zero external crates, zero network calls, `#![forbid(unsafe_code)]`, zero
//! production panics, and zero bare hex literals (colors sourced strictly from
//! `FrostPalette`).

#![forbid(unsafe_code)]

use nsh_core::{
    element::{ImageSrc, View, svg},
    geometry::px,
    prelude::*,
};

use crate::ui::theme::{FrostTheme, RADIUS_INSET};

const QR_QUIET_ZONE: usize = 4;

#[derive(Debug, Clone, Copy)]
struct VersionSpec {
    version: u8,
    size: usize,
    total_data_codewords: usize,
    ec_per_block: usize,
    blocks_group1: usize,
    data_per_block_g1: usize,
    blocks_group2: usize,
    data_per_block_g2: usize,
    alignments: &'static [usize],
}

// ISO/IEC 18004 level L. Long blocks carry one extra data codeword.
const fn spec(
    version: u8,
    ec: usize,
    short: usize,
    data: usize,
    long: usize,
    alignments: &'static [usize],
) -> VersionSpec {
    VersionSpec {
        version,
        size: 17 + 4 * version as usize,
        total_data_codewords: (short + long) * data + long,
        ec_per_block: ec,
        blocks_group1: short,
        data_per_block_g1: data,
        blocks_group2: long,
        data_per_block_g2: data + 1,
        alignments,
    }
}

const VERSION_SPECS: [VersionSpec; 40] = [
    spec(1, 7, 1, 19, 0, &[]),
    spec(2, 10, 1, 34, 0, &[6, 18]),
    spec(3, 15, 1, 55, 0, &[6, 22]),
    spec(4, 20, 1, 80, 0, &[6, 26]),
    spec(5, 26, 1, 108, 0, &[6, 30]),
    spec(6, 18, 2, 68, 0, &[6, 34]),
    spec(7, 20, 2, 78, 0, &[6, 22, 38]),
    spec(8, 24, 2, 97, 0, &[6, 24, 42]),
    spec(9, 30, 2, 116, 0, &[6, 26, 46]),
    spec(10, 18, 2, 68, 2, &[6, 28, 50]),
    spec(11, 20, 4, 81, 0, &[6, 30, 54]),
    spec(12, 24, 2, 92, 2, &[6, 32, 58]),
    spec(13, 26, 4, 107, 0, &[6, 34, 62]),
    spec(14, 30, 3, 115, 1, &[6, 26, 46, 66]),
    spec(15, 22, 5, 87, 1, &[6, 26, 48, 70]),
    spec(16, 24, 5, 98, 1, &[6, 26, 50, 74]),
    spec(17, 28, 1, 107, 5, &[6, 30, 54, 78]),
    spec(18, 30, 5, 120, 1, &[6, 30, 56, 82]),
    spec(19, 28, 3, 113, 4, &[6, 30, 58, 86]),
    spec(20, 28, 3, 107, 5, &[6, 34, 62, 90]),
    spec(21, 28, 4, 116, 4, &[6, 28, 50, 72, 94]),
    spec(22, 28, 2, 111, 7, &[6, 26, 50, 74, 98]),
    spec(23, 30, 4, 121, 5, &[6, 30, 54, 78, 102]),
    spec(24, 30, 6, 117, 4, &[6, 28, 54, 80, 106]),
    spec(25, 26, 8, 106, 4, &[6, 32, 58, 84, 110]),
    spec(26, 28, 10, 114, 2, &[6, 30, 58, 86, 114]),
    spec(27, 30, 8, 122, 4, &[6, 34, 62, 90, 118]),
    spec(28, 30, 3, 117, 10, &[6, 26, 50, 74, 98, 122]),
    spec(29, 30, 7, 116, 7, &[6, 30, 54, 78, 102, 126]),
    spec(30, 30, 5, 115, 10, &[6, 26, 52, 78, 104, 130]),
    spec(31, 30, 13, 115, 3, &[6, 30, 56, 82, 108, 134]),
    spec(32, 30, 17, 115, 0, &[6, 34, 60, 86, 112, 138]),
    spec(33, 30, 17, 115, 1, &[6, 30, 58, 86, 114, 142]),
    spec(34, 30, 13, 115, 6, &[6, 34, 62, 90, 118, 146]),
    spec(35, 30, 12, 121, 7, &[6, 30, 54, 78, 102, 126, 150]),
    spec(36, 30, 6, 121, 14, &[6, 24, 50, 76, 102, 128, 154]),
    spec(37, 30, 17, 122, 4, &[6, 28, 54, 80, 106, 132, 158]),
    spec(38, 30, 4, 122, 18, &[6, 32, 58, 84, 110, 136, 162]),
    spec(39, 30, 20, 117, 4, &[6, 26, 54, 82, 110, 138, 166]),
    spec(40, 30, 19, 118, 6, &[6, 30, 58, 86, 114, 142, 170]),
];

/// Encoded square boolean QR code matrix (without quiet zone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub version: u8,
    pub size: usize,
    modules: Vec<bool>,
}

impl QrMatrix {
    /// Encodes a UTF-8 string payload into a scannable ISO/IEC 18004 QR matrix (EC Level L).
    pub fn encode(payload: &str) -> Result<Self, String> {
        let bytes = payload.as_bytes();
        let spec = select_version(bytes.len()).ok_or_else(|| {
            format!(
                "QR payload length {} exceeds Version 40 EC-L capacity (2953 bytes)",
                bytes.len()
            )
        })?;

        let data_codewords = encode_byte_mode_data(bytes, spec);
        let all_codewords = add_ec_and_interleave(&data_codewords, spec);

        let n = spec.size;
        let mut base = vec![false; n * n];
        let mut is_function = vec![false; n * n];

        draw_function_patterns(spec, &mut base, &mut is_function);
        draw_codewords(n, &all_codewords, &mut base, &is_function);

        let mut best_mask = 0u8;
        let mut best_penalty = u32::MAX;
        let mut best_modules = base.clone();

        for mask in 0u8..8u8 {
            let mut candidate = base.clone();
            apply_mask(n, mask, &mut candidate, &is_function);
            draw_format_bits(n, mask, &mut candidate);
            let penalty = compute_penalty(n, &candidate);
            if penalty < best_penalty {
                best_penalty = penalty;
                best_mask = mask;
                best_modules = candidate;
            }
        }
        let _ = best_mask;

        Ok(Self {
            version: spec.version,
            size: n,
            modules: best_modules,
        })
    }

    /// Returns whether module `(x, y)` is dark (`true`) or light (`false`).
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x < self.size && y < self.size {
            self.modules
                .get(y * self.size + x)
                .copied()
                .unwrap_or(false)
        } else {
            false
        }
    }

    /// Counts total dark modules in the matrix.
    pub fn dark_count(&self) -> usize {
        self.modules.iter().filter(|&&m| m).count()
    }

    /// Builds a crisp vector SVG document using `currentColor` for dark modules
    /// (including a standard 4-module quiet zone around the symbol).
    pub fn to_current_color_svg(&self) -> String {
        let total = self.size + QR_QUIET_ZONE * 2;
        let mut path = String::with_capacity(self.dark_count() * 14);
        for y in 0..self.size {
            let mut x = 0;
            while x < self.size {
                if self.get(x, y) {
                    let start = x;
                    while x < self.size && self.get(x, y) {
                        x += 1;
                    }
                    let run = x - start;
                    let gx = start + QR_QUIET_ZONE;
                    let gy = y + QR_QUIET_ZONE;
                    path.push_str(&format!("M{gx},{gy}h{run}v1h-{run}z"));
                } else {
                    x += 1;
                }
            }
        }
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" shape-rendering="crispEdges"><path d="{path}" fill="currentColor"/></svg>"#
        )
    }
}

/// Renders a scannable vector QR code inside a clean high-contrast Frost v2 card
/// (always dark ink on matte white backing regardless of Paper/Obsidian theme so
/// mobile cameras scan reliably).
pub fn qr_code_view(theme: Signal<FrostTheme>, matrix: &QrMatrix, size_pt: f32) -> View {
    let svg_markup = matrix.to_current_color_svg();
    let src = ImageSrc::svg_markup(&svg_markup);
    view()
        .w(px(size_pt))
        .h(px(size_pt))
        .p(px(8.0))
        .rounded(px(RADIUS_INSET))
        .bg(move || theme.get().palette().qr_bg)
        .border_1()
        .border_color(move || theme.get().palette().hairline)
        .items_center()
        .justify_center()
        .child(
            svg(src)
                .w(px((size_pt - 16.0).max(32.0)))
                .h(px((size_pt - 16.0).max(32.0)))
                .text_color(move || theme.get().palette().qr_fg),
        )
}

fn select_version(byte_len: usize) -> Option<VersionSpec> {
    for spec in VERSION_SPECS {
        let count_bits = if spec.version <= 9 { 8 } else { 16 };
        let header_bits = 4 + count_bits;
        let max_bits = spec.total_data_codewords * 8;
        if header_bits + byte_len * 8 <= max_bits {
            return Some(spec);
        }
    }
    None
}

fn encode_byte_mode_data(bytes: &[u8], spec: VersionSpec) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::with_capacity(spec.total_data_codewords * 8);
    // Mode indicator: Byte mode = 0100
    push_bits(&mut bits, 0b0100, 4);
    let count_bits = if spec.version <= 9 { 8 } else { 16 };
    push_bits(&mut bits, bytes.len() as u32, count_bits);
    for &b in bytes {
        push_bits(&mut bits, u32::from(b), 8);
    }

    let capacity_bits = spec.total_data_codewords * 8;
    let terminator = (capacity_bits.saturating_sub(bits.len())).min(4);
    push_bits(&mut bits, 0, terminator);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }

    let mut codewords = Vec::with_capacity(spec.total_data_codewords);
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for &bit in chunk {
            byte = (byte << 1) | u8::from(bit);
        }
        codewords.push(byte);
    }

    let mut pad_toggle = false;
    while codewords.len() < spec.total_data_codewords {
        codewords.push(if pad_toggle { 0x11 } else { 0xEC });
        pad_toggle = !pad_toggle;
    }
    codewords
}

fn push_bits(out: &mut Vec<bool>, val: u32, len: usize) {
    for i in (0..len).rev() {
        out.push(((val >> i) & 1) != 0);
    }
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    res
}

fn rs_generator_poly(degree: usize) -> Vec<u8> {
    let mut poly = vec![1u8];
    let mut root = 1u8;
    for _ in 0..degree {
        let mut next = vec![0u8; poly.len() + 1];
        for (i, &coeff) in poly.iter().enumerate() {
            next[i] ^= coeff;
            next[i + 1] ^= gf_mul(coeff, root);
        }
        poly = next;
        root = gf_mul(root, 2);
    }
    poly
}

fn rs_compute_ec(data: &[u8], ec_len: usize) -> Vec<u8> {
    let generator = rs_generator_poly(ec_len);
    let mut rem = vec![0u8; ec_len];
    for &b in data {
        let factor = b ^ rem.first().copied().unwrap_or(0);
        rem.rotate_left(1);
        if let Some(last) = rem.last_mut() {
            *last = 0;
        }
        for (r, &g) in rem.iter_mut().zip(generator.iter().skip(1)) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

fn add_ec_and_interleave(data: &[u8], spec: VersionSpec) -> Vec<u8> {
    let mut data_blocks: Vec<&[u8]> = Vec::new();
    let mut ec_blocks: Vec<Vec<u8>> = Vec::new();
    let mut offset = 0usize;

    for _ in 0..spec.blocks_group1 {
        let end = (offset + spec.data_per_block_g1).min(data.len());
        let slice = &data[offset..end];
        data_blocks.push(slice);
        ec_blocks.push(rs_compute_ec(slice, spec.ec_per_block));
        offset = end;
    }
    for _ in 0..spec.blocks_group2 {
        let end = (offset + spec.data_per_block_g2).min(data.len());
        let slice = &data[offset..end];
        data_blocks.push(slice);
        ec_blocks.push(rs_compute_ec(slice, spec.ec_per_block));
        offset = end;
    }

    let max_data_len = data_blocks.iter().map(|b| b.len()).max().unwrap_or(0);
    let mut out = Vec::with_capacity(
        spec.total_data_codewords + (spec.blocks_group1 + spec.blocks_group2) * spec.ec_per_block,
    );
    for i in 0..max_data_len {
        for block in &data_blocks {
            if let Some(&byte) = block.get(i) {
                out.push(byte);
            }
        }
    }
    for i in 0..spec.ec_per_block {
        for block in &ec_blocks {
            if let Some(&byte) = block.get(i) {
                out.push(byte);
            }
        }
    }
    out
}

fn set_func(n: usize, x: usize, y: usize, dark: bool, mods: &mut [bool], func: &mut [bool]) {
    if x < n && y < n {
        let idx = y * n + x;
        if let Some(m) = mods.get_mut(idx) {
            *m = dark;
        }
        if let Some(f) = func.get_mut(idx) {
            *f = true;
        }
    }
}

fn draw_finder(n: usize, cx: usize, cy: usize, mods: &mut [bool], func: &mut [bool]) {
    for dy in -4isize..=4isize {
        for dx in -4isize..=4isize {
            let x = cx as isize + dx;
            let y = cy as isize + dy;
            if x >= 0 && y >= 0 && (x as usize) < n && (y as usize) < n {
                let dist = dx.abs().max(dy.abs());
                let dark = dist != 2 && dist != 4;
                set_func(n, x as usize, y as usize, dark, mods, func);
            }
        }
    }
}

fn draw_alignment(n: usize, cx: usize, cy: usize, mods: &mut [bool], func: &mut [bool]) {
    for dy in -2isize..=2isize {
        for dx in -2isize..=2isize {
            let x = (cx as isize + dx) as usize;
            let y = (cy as isize + dy) as usize;
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 1;
            set_func(n, x, y, dark, mods, func);
        }
    }
}

fn draw_function_patterns(spec: VersionSpec, mods: &mut [bool], func: &mut [bool]) {
    let n = spec.size;

    // Timing patterns
    for i in 0..n {
        let dark = i % 2 == 0;
        set_func(n, 6, i, dark, mods, func);
        set_func(n, i, 6, dark, mods, func);
    }

    // Three 7×7 finder patterns + 1-module separators
    draw_finder(n, 3, 3, mods, func);
    draw_finder(n, n - 4, 3, mods, func);
    draw_finder(n, 3, n - 4, mods, func);

    // Alignment patterns
    let coords = spec.alignments;
    for (iy, &cy) in coords.iter().enumerate() {
        for (ix, &cx) in coords.iter().enumerate() {
            let is_top_left = ix == 0 && iy == 0;
            let is_top_right = ix + 1 == coords.len() && iy == 0;
            let is_bottom_left = ix == 0 && iy + 1 == coords.len();
            if !(is_top_left || is_top_right || is_bottom_left) {
                draw_alignment(n, cx, cy, mods, func);
            }
        }
    }

    // Reserve format information strips + mandatory dark module at (8, n-8)
    for i in 0..=8 {
        if i != 6 {
            set_func(n, 8, i, false, mods, func);
            set_func(n, i, 8, false, mods, func);
        }
    }
    for i in 0..8 {
        set_func(n, n - 1 - i, 8, false, mods, func);
    }
    for i in 0..7 {
        set_func(n, 8, n - 1 - i, false, mods, func);
    }
    set_func(n, 8, n - 8, true, mods, func);

    // Version information blocks for Version >= 7
    if spec.version >= 7 {
        let bits = compute_version_bits(spec.version);
        for i in 0..18usize {
            let dark = ((bits >> i) & 1) != 0;
            let a = n - 11 + (i % 3);
            let b = i / 3;
            set_func(n, a, b, dark, mods, func);
            set_func(n, b, a, dark, mods, func);
        }
    }
}

fn compute_version_bits(version: u8) -> u32 {
    let mut rem = u32::from(version);
    for _ in 0..12 {
        rem = (rem << 1) ^ (((rem >> 11) & 1) * 0x1F25);
    }
    (u32::from(version) << 12) | rem
}

fn compute_format_bits(mask: u8) -> u32 {
    // EC Level L indicator = 01
    let data = (0b01u32 << 3) | u32::from(mask & 7);
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ (((rem >> 9) & 1) * 0x537);
    }
    ((data << 10) | rem) ^ 0x5412
}

fn draw_format_bits(n: usize, mask: u8, mods: &mut [bool]) {
    let bits = compute_format_bits(mask);
    let bit = |idx: usize| ((bits >> idx) & 1) != 0;

    // Top-left around finder
    for i in 0..6usize {
        if let Some(m) = mods.get_mut(i * n + 8) {
            *m = bit(i);
        }
    }
    if let Some(m) = mods.get_mut(7 * n + 8) {
        *m = bit(6);
    }
    if let Some(m) = mods.get_mut(8 * n + 8) {
        *m = bit(7);
    }
    if let Some(m) = mods.get_mut(8 * n + 7) {
        *m = bit(8);
    }
    for i in 9..15usize {
        let x = 14 - i;
        if let Some(m) = mods.get_mut(8 * n + x) {
            *m = bit(i);
        }
    }

    // Bottom-left and top-right copies
    for i in 0..8usize {
        let x = n - 1 - i;
        if let Some(m) = mods.get_mut(8 * n + x) {
            *m = bit(i);
        }
    }
    for i in 8..15usize {
        let y = n - 15 + i;
        if let Some(m) = mods.get_mut(y * n + 8) {
            *m = bit(i);
        }
    }
    if let Some(m) = mods.get_mut((n - 8) * n + 8) {
        *m = true;
    }
}

fn draw_codewords(n: usize, codewords: &[u8], mods: &mut [bool], func: &[bool]) {
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut right = n as isize - 1;
    let mut upward = true;

    while right >= 1 {
        if right == 6 {
            right = 5;
        }
        for step in 0..n {
            let y = if upward { n - 1 - step } else { step };
            for col_off in 0..2isize {
                let x = (right - col_off) as usize;
                let idx = y * n + x;
                if !func.get(idx).copied().unwrap_or(true) {
                    let dark = if bit_idx < total_bits {
                        let byte = codewords.get(bit_idx / 8).copied().unwrap_or(0);
                        ((byte >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    if let Some(m) = mods.get_mut(idx) {
                        *m = dark;
                    }
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
}

fn mask_condition(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (x + y).is_multiple_of(3),
        4 => ((y / 2) + (x / 3)).is_multiple_of(2),
        5 => ((x * y) % 2) + ((x * y) % 3) == 0,
        6 => (((x * y) % 2) + ((x * y) % 3)).is_multiple_of(2),
        _ => (((x + y) % 2) + ((x * y) % 3)).is_multiple_of(2),
    }
}

fn apply_mask(n: usize, mask: u8, mods: &mut [bool], func: &[bool]) {
    for y in 0..n {
        for x in 0..n {
            let idx = y * n + x;
            if !func.get(idx).copied().unwrap_or(true)
                && mask_condition(mask, x, y)
                && let Some(m) = mods.get_mut(idx)
            {
                *m = !*m;
            }
        }
    }
}

fn compute_penalty(n: usize, mods: &[bool]) -> u32 {
    let at = |x: usize, y: usize| mods.get(y * n + x).copied().unwrap_or(false);
    let mut score = 0u32;

    // Rule 1: runs of >= 5 same-colored modules in rows and columns
    for y in 0..n {
        let mut run_color = at(0, y);
        let mut run_len = 1u32;
        for x in 1..n {
            let c = at(x, y);
            if c == run_color {
                run_len += 1;
                if run_len == 5 {
                    score += 3;
                } else if run_len > 5 {
                    score += 1;
                }
            } else {
                run_color = c;
                run_len = 1;
            }
        }
    }
    for x in 0..n {
        let mut run_color = at(x, 0);
        let mut run_len = 1u32;
        for y in 1..n {
            let c = at(x, y);
            if c == run_color {
                run_len += 1;
                if run_len == 5 {
                    score += 3;
                } else if run_len > 5 {
                    score += 1;
                }
            } else {
                run_color = c;
                run_len = 1;
            }
        }
    }

    // Rule 2: 2x2 blocks of same color
    for y in 0..n.saturating_sub(1) {
        for x in 0..n.saturating_sub(1) {
            let c = at(x, y);
            if c == at(x + 1, y) && c == at(x, y + 1) && c == at(x + 1, y + 1) {
                score += 3;
            }
        }
    }

    // Rule 4: dark/light balance
    let dark = mods.iter().filter(|&&m| m).count();
    let total = n * n;
    if let Some(pct) = (dark * 100).checked_div(total) {
        let diff = pct.abs_diff(50);
        score += ((diff / 5) * 10) as u32;
    }

    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_matrix_encodes_pairing_uri_with_valid_finder_patterns_and_svg() {
        let uri = "peer://pair?v=1&host=host_demo_01&token=abc123def456&relay=wss://relay.peer.local&fp=849201";
        let qr = QrMatrix::encode(uri).expect("encode ADR 155 pairing URI");
        assert!(qr.version >= 4 && qr.version <= 10);
        assert_eq!(qr.size, 17 + (qr.version as usize) * 4);
        assert!(qr.dark_count() > 100);

        // Top-left 7x7 finder outer ring and 3x3 center must be dark
        for x in 0..7 {
            assert!(qr.get(x, 0), "top-left finder top edge ({x},0)");
            assert!(qr.get(x, 6), "top-left finder bottom edge ({x},6)");
        }
        assert!(qr.get(3, 3), "top-left finder center");
        assert!(!qr.get(1, 1), "top-left finder inner white ring");

        // Top-right & bottom-left finder centers
        assert!(qr.get(qr.size - 4, 3), "top-right finder center");
        assert!(qr.get(3, qr.size - 4), "bottom-left finder center");

        // Mandatory dark module at (8, size-8)
        assert!(qr.get(8, qr.size - 8));

        let svg = qr.to_current_color_svg();
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("shape-rendering=\"crispEdges\""));
        assert!(svg.contains("fill=\"currentColor\""));
    }

    #[test]
    fn qr_matrix_rejects_oversized_payload_cleanly_without_panic() {
        for len in [400, 1014, 2953] {
            let qr = QrMatrix::encode(&"x".repeat(len)).unwrap();
            assert!(qr.version > 10 && qr.size == 17 + 4 * qr.version as usize);
        }
        let huge = "x".repeat(2954);
        assert!(QrMatrix::encode(&huge).is_err());
    }
}
