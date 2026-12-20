//! Pure-offline Mermaid diagram sandbox plugin with dual-key (`content_hash + FrostTheme`)
//! caching, strict CSP-nonced WebView isolation, Airspace suspension, and graceful
//! syntax fallback.
//!
//! Security & offline guarantees (ADR 166 §3.1 / §8.1 / R3 / R7):
//! - Zero external CDN, font, or script fetches (`default-src 'none'`, `connect-src 'none'`);
//! - Same sandbox boundary as `canvas.rs`: `incognito(true)`, `allow_navigation(vec![])`,
//!   fresh 128-bit CSPRNG CSP nonce per render, zero host RPC bridge,
//!   `#[serde(deny_unknown_fields)]` `<= 128 B` message cap, `<= 512 KiB` document cap;
//! - Dual-key cache (`content_hash + FrostTheme`) prevents rebuilds on scroll or unrelated refresh;
//! - Suspends OS WebView immediately when `OverlayAirspaceCoordinator::is_active()`.

#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    fmt,
    sync::{Mutex, OnceLock},
};

use nsh_core::{
    element::{ImageSrc, View, WebNavigation, svg, web_view_html},
    geometry::px,
    prelude::*,
};

use crate::{
    state::RuntimeBridge,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        canvas::{
            CanvasCardMode, CanvasSandboxError, MAX_CANVAS_HTML_BYTES, format_kb,
            generate_csp_nonce, parse_canvas_message, validate_offline_html_budget,
        },
        controls::{icon_button, raised_section_card, segmented_control},
        i18n::UiStrings,
        icons::{CraftedObjectKind, PeerIconName, crafted_object_icon, peer_icon},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme},
    },
};

const MERMAID_SANDBOX_TEMPLATE: &str = include_str!("mermaid_sandbox.html");

/// Errors produced during offline Mermaid diagram compilation or sandbox wrapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MermaidError {
    SyntaxInvalid(String),
    Sandbox(CanvasSandboxError),
}

impl fmt::Display for MermaidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SyntaxInvalid(msg) => write!(f, "invalid mermaid syntax: {msg}"),
            Self::Sandbox(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for MermaidError {}

/// Deterministic 64-bit FNV-1a hash used as the primary content cache key.
pub fn content_hash_64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Cache key combining diagram source hash and active Frost theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MermaidCacheKey {
    pub content_hash: u64,
    pub theme: FrostTheme,
}

/// Cached rendered Mermaid SVG result plus hit/miss observability counters.
#[derive(Debug, Default)]
pub struct MermaidRenderCache {
    entries: HashMap<MermaidCacheKey, Result<String, String>>,
    pub hits: u64,
    pub misses: u64,
}

impl MermaidRenderCache {
    pub fn get_or_render(
        &mut self,
        source: &str,
        theme: FrostTheme,
    ) -> Result<String, MermaidError> {
        let key = MermaidCacheKey {
            content_hash: content_hash_64(source),
            theme,
        };
        if let Some(cached) = self.entries.get(&key) {
            self.hits = self.hits.saturating_add(1);
            return cached.clone().map_err(MermaidError::SyntaxInvalid);
        }
        self.misses = self.misses.saturating_add(1);
        let rendered = render_mermaid_svg_offline(source, theme);
        // Bound cache size cleanly so long chats never leak memory.
        if self.entries.len() >= 128 {
            self.entries.clear();
        }
        match &rendered {
            Ok(svg_doc) => {
                self.entries.insert(key, Ok(svg_doc.clone()));
            }
            Err(MermaidError::SyntaxInvalid(msg)) => {
                self.entries.insert(key, Err(msg.clone()));
            }
            Err(MermaidError::Sandbox(_)) => {}
        }
        rendered
    }
}

static GLOBAL_MERMAID_CACHE: OnceLock<Mutex<MermaidRenderCache>> = OnceLock::new();

fn global_cache() -> &'static Mutex<MermaidRenderCache> {
    GLOBAL_MERMAID_CACHE.get_or_init(|| Mutex::new(MermaidRenderCache::default()))
}

/// Looks up or synthesizes an offline Frost-themed SVG for `source` under `theme`.
pub fn cached_mermaid_svg(source: &str, theme: FrostTheme) -> Result<String, MermaidError> {
    if let Ok(mut guard) = global_cache().lock() {
        return guard.get_or_render(source, theme);
    }
    render_mermaid_svg_offline(source, theme)
}

/// Wraps an offline Mermaid diagram into the strict CSP-nonced sandbox HTML document
/// (zero remote origins, fresh 128-bit CSPRNG nonce, 512 KiB budget).
pub fn build_mermaid_sandbox_html(source: &str, theme: FrostTheme) -> Result<String, MermaidError> {
    validate_offline_html_budget(source).map_err(MermaidError::Sandbox)?;
    let svg_markup = cached_mermaid_svg(source, theme)?;
    let nonce = generate_csp_nonce().map_err(MermaidError::Sandbox)?;
    let html = MERMAID_SANDBOX_TEMPLATE
        .replace("THEME", if theme.is_dark() { "dark" } else { "light" })
        .replace("CSP_NONCE", &nonce)
        .replace("MERMAID_SVG", &svg_markup);
    validate_offline_html_budget(&html).map_err(MermaidError::Sandbox)?;
    Ok(html)
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Debug, Clone)]
struct FlowNode {
    id: String,
    label: String,
    diamond: bool,
    pill: bool,
}

#[derive(Debug, Clone)]
struct FlowEdge {
    from: String,
    to: String,
    label: Option<String>,
    dashed: bool,
}

fn parse_node_token(raw: &str) -> Option<FlowNode> {
    let token = raw.trim().trim_end_matches(';');
    if token.is_empty() {
        return None;
    }
    for (open, close, diamond, pill) in [
        ("((", "))", false, true),
        ("([", "])", false, true),
        ("[", "]", false, false),
        ("(", ")", false, true),
        ("{", "}", true, false),
    ] {
        if let Some(start) = token.find(open)
            && token.ends_with(close)
            && start > 0
            && token.len() > start + open.len() + close.len()
        {
            let id = token[..start].trim().to_owned();
            let label = token[start + open.len()..token.len() - close.len()]
                .trim()
                .trim_matches('"')
                .to_owned();
            if !id.is_empty() {
                let final_label = if label.is_empty() { id.clone() } else { label };
                return Some(FlowNode {
                    id,
                    label: final_label,
                    diamond,
                    pill,
                });
            }
        }
    }
    let id = token.trim_matches('"').to_owned();
    if id.is_empty()
        || id.contains(' ')
        || !id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return None;
    }
    Some(FlowNode {
        label: id.clone(),
        id,
        diamond: false,
        pill: false,
    })
}

fn upsert_node(nodes: &mut Vec<FlowNode>, candidate: FlowNode) {
    if let Some(existing) = nodes.iter_mut().find(|n| n.id == candidate.id) {
        if existing.label == existing.id && candidate.label != candidate.id {
            existing.label = candidate.label;
            existing.diamond = candidate.diamond;
            existing.pill = candidate.pill;
        }
    } else {
        nodes.push(candidate);
    }
}

/// Pure-offline deterministic Mermaid diagram SVG renderer supporting:
/// - `flowchart` / `graph` (`LR`, `RL`, `TD`, `TB`, `BT`)
/// - `sequenceDiagram`
/// - `stateDiagram` / `stateDiagram-v2`
/// - `pie`
pub fn render_mermaid_svg_offline(source: &str, theme: FrostTheme) -> Result<String, MermaidError> {
    let lines: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .collect();
    let Some(header) = lines.first().copied() else {
        return Err(MermaidError::SyntaxInvalid("empty diagram".to_owned()));
    };
    let lower_header = header.to_ascii_lowercase();
    let pal = theme.mermaid_svg_palette();

    if lower_header.starts_with("flowchart") || lower_header.starts_with("graph") {
        let horizontal = lower_header.contains(" lr") || lower_header.contains(" rl");
        return render_flowchart_svg(&lines[1..], horizontal, pal);
    }
    if lower_header.starts_with("sequencediagram") {
        return render_sequence_svg(&lines[1..], pal);
    }
    if lower_header.starts_with("statediagram") {
        return render_flowchart_svg(&lines[1..], false, pal);
    }
    if lower_header.starts_with("pie") {
        return render_pie_svg(&lines[1..], pal);
    }

    Err(MermaidError::SyntaxInvalid(format!(
        "unsupported header '{header}'"
    )))
}

fn split_edge_line(line: &str) -> Option<(&str, &str, Option<&str>, bool)> {
    for (op, dashed) in [
        ("-.->", true),
        ("==>", false),
        ("-->", false),
        ("---", false),
    ] {
        if let Some(idx) = line.find(op) {
            let lhs = line[..idx].trim();
            let rhs_raw = line[idx + op.len()..].trim();
            if let Some(after_bar) = rhs_raw.strip_prefix('|')
                && let Some(end_bar) = after_bar.find('|')
            {
                let label = after_bar[..end_bar].trim();
                let rhs = after_bar[end_bar + 1..].trim();
                return Some((lhs, rhs, (!label.is_empty()).then_some(label), dashed));
            }
            return Some((lhs, rhs_raw, None, dashed));
        }
    }
    None
}

fn render_flowchart_svg(
    body_lines: &[&str],
    horizontal: bool,
    pal: crate::ui::theme::MermaidSvgPalette,
) -> Result<String, MermaidError> {
    let mut nodes: Vec<FlowNode> = Vec::new();
    let mut edges: Vec<FlowEdge> = Vec::new();

    for raw_line in body_lines {
        let line = raw_line.trim().trim_end_matches(';');
        if line.is_empty()
            || line.starts_with("subgraph")
            || line == "end"
            || line.starts_with("style ")
            || line.starts_with("classDef ")
        {
            continue;
        }
        // Handle optional `: label` syntax from stateDiagram
        let (clean_line, colon_label) = if let Some((left, right)) = line.split_once(':') {
            (left.trim(), Some(right.trim()))
        } else {
            (line, None)
        };
        if let Some((lhs, rhs, inline_label, dashed)) = split_edge_line(clean_line) {
            let from_node = if lhs == "[*]" {
                FlowNode {
                    id: "__start__".to_owned(),
                    label: "开始".to_owned(),
                    diamond: false,
                    pill: true,
                }
            } else {
                parse_node_token(lhs).ok_or_else(|| {
                    MermaidError::SyntaxInvalid(format!("invalid source node '{lhs}'"))
                })?
            };
            let to_node = if rhs == "[*]" {
                FlowNode {
                    id: "__end__".to_owned(),
                    label: "完成".to_owned(),
                    diamond: false,
                    pill: true,
                }
            } else {
                parse_node_token(rhs).ok_or_else(|| {
                    MermaidError::SyntaxInvalid(format!("invalid target node '{rhs}'"))
                })?
            };
            let from_id = from_node.id.clone();
            let to_id = to_node.id.clone();
            upsert_node(&mut nodes, from_node);
            upsert_node(&mut nodes, to_node);
            edges.push(FlowEdge {
                from: from_id,
                to: to_id,
                label: inline_label
                    .or(colon_label)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                dashed,
            });
        } else if let Some(node) = parse_node_token(clean_line) {
            upsert_node(&mut nodes, node);
        }
    }

    if nodes.is_empty() {
        return Err(MermaidError::SyntaxInvalid(
            "no valid nodes found".to_owned(),
        ));
    }

    // Assign topological layer ranks cleanly without cycles hanging.
    let mut ranks: HashMap<String, usize> = HashMap::new();
    for node in &nodes {
        ranks.insert(node.id.clone(), 0);
    }
    for _ in 0..nodes.len().min(12) {
        let mut changed = false;
        for edge in &edges {
            let r_from = ranks.get(&edge.from).copied().unwrap_or(0);
            let r_to = ranks.get(&edge.to).copied().unwrap_or(0);
            if r_to <= r_from {
                ranks.insert(edge.to.clone(), r_from + 1);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let max_rank = ranks.values().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_rank + 1];
    for (idx, node) in nodes.iter().enumerate() {
        let r = ranks.get(&node.id).copied().unwrap_or(0).min(max_rank);
        layers[r].push(idx);
    }

    let node_w: f32 = 136.0;
    let node_h: f32 = 38.0;
    let gap_x: f32 = 44.0;
    let gap_y: f32 = 24.0;
    let pad: f32 = 20.0;

    let max_lane = layers.iter().map(Vec::len).max().unwrap_or(1);
    let mut positions: Vec<(f32, f32)> = vec![(0.0, 0.0); nodes.len()];

    let (svg_w, svg_h) = if horizontal {
        let total_w = pad * 2.0
            + (layers.len() as f32) * node_w
            + ((layers.len().saturating_sub(1)) as f32) * gap_x;
        let total_h =
            pad * 2.0 + (max_lane as f32) * node_h + ((max_lane.saturating_sub(1)) as f32) * gap_y;
        for (col, indices) in layers.iter().enumerate() {
            let col_h = (indices.len() as f32) * node_h
                + ((indices.len().saturating_sub(1)) as f32) * gap_y;
            let start_y = (total_h - col_h) * 0.5;
            let x = pad + (col as f32) * (node_w + gap_x);
            for (row, &node_idx) in indices.iter().enumerate() {
                let y = start_y + (row as f32) * (node_h + gap_y);
                positions[node_idx] = (x, y);
            }
        }
        (total_w, total_h)
    } else {
        let total_w =
            pad * 2.0 + (max_lane as f32) * node_w + ((max_lane.saturating_sub(1)) as f32) * gap_x;
        let total_h = pad * 2.0
            + (layers.len() as f32) * node_h
            + ((layers.len().saturating_sub(1)) as f32) * gap_y;
        for (row, indices) in layers.iter().enumerate() {
            let row_w = (indices.len() as f32) * node_w
                + ((indices.len().saturating_sub(1)) as f32) * gap_x;
            let start_x = (total_w - row_w) * 0.5;
            let y = pad + (row as f32) * (node_h + gap_y);
            for (col, &node_idx) in indices.iter().enumerate() {
                let x = start_x + (col as f32) * (node_w + gap_x);
                positions[node_idx] = (x, y);
            }
        }
        (total_w, total_h)
    };

    let mut out = String::with_capacity(2048);
    out.push_str(&format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {svg_w:.0} {svg_h:.0}" width="{svg_w:.0}" height="{svg_h:.0}">"##,
    ));
    out.push_str(&format!(
        r##"<defs><marker id="arrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="{}"/></marker></defs>"##,
        pal.edge
    ));
    out.push_str(&format!(
        r##"<rect x="0" y="0" width="{svg_w:.0}" height="{svg_h:.0}" rx="10" fill="{}"/>"##,
        pal.background
    ));

    // Draw edges with smooth cubic Bezier curves.
    for edge in &edges {
        let Some(fi) = nodes.iter().position(|n| n.id == edge.from) else {
            continue;
        };
        let Some(ti) = nodes.iter().position(|n| n.id == edge.to) else {
            continue;
        };
        let (fx, fy) = positions[fi];
        let (tx, ty) = positions[ti];
        let (x1, y1, x2, y2, cx1, cy1, cx2, cy2) = if horizontal {
            let x1 = fx + node_w;
            let y1 = fy + node_h * 0.5;
            let x2 = tx - 3.0;
            let y2 = ty + node_h * 0.5;
            let mid_x = (x1 + x2) * 0.5;
            (x1, y1, x2, y2, mid_x, y1, mid_x, y2)
        } else {
            let x1 = fx + node_w * 0.5;
            let y1 = fy + node_h;
            let x2 = tx + node_w * 0.5;
            let y2 = ty - 3.0;
            let mid_y = (y1 + y2) * 0.5;
            (x1, y1, x2, y2, x1, mid_y, x2, mid_y)
        };
        let dash = if edge.dashed {
            r#" stroke-dasharray="4 3""#
        } else {
            ""
        };
        out.push_str(&format!(
            r##"<path d="M {x1:.1} {y1:.1} C {cx1:.1} {cy1:.1}, {cx2:.1} {cy2:.1}, {x2:.1} {y2:.1}" fill="none" stroke="{}" stroke-width="1.5"{dash} marker-end="url(#arrow)"/>"##,
            pal.edge
        ));
        if let Some(ref lbl) = edge.label {
            let lx = (x1 + x2) * 0.5;
            let ly = (y1 + y2) * 0.5 - 5.0;
            out.push_str(&format!(
                r##"<text x="{lx:.1}" y="{ly:.1}" text-anchor="middle" font-family="PingFang SC, -apple-system, sans-serif" font-size="10.5" fill="{}">{}</text>"##,
                pal.muted_text,
                escape_xml(lbl)
            ));
        }
    }

    // Draw nodes in crisp Frost v2 cards.
    for (idx, node) in nodes.iter().enumerate() {
        let (x, y) = positions[idx];
        let rx = if node.pill { 19.0 } else { 10.0 };
        let fill = if idx == 0 {
            pal.accent_fill
        } else {
            pal.node_fill
        };
        if node.diamond {
            let cx = x + node_w * 0.5;
            let cy = y + node_h * 0.5;
            let pts = format!(
                "{cx:.1},{y:.1} {:.1},{cy:.1} {cx:.1},{:.1} {x:.1},{cy:.1}",
                x + node_w,
                y + node_h
            );
            out.push_str(&format!(
                r##"<polygon points="{pts}" fill="{fill}" stroke="{}" stroke-width="1.2"/>"##,
                pal.node_stroke
            ));
        } else {
            out.push_str(&format!(
                r##"<rect x="{x:.1}" y="{y:.1}" width="{node_w:.1}" height="{node_h:.1}" rx="{rx:.1}" fill="{fill}" stroke="{}" stroke-width="1.2"/>"##,
                pal.node_stroke
            ));
        }
        let tx = x + node_w * 0.5;
        let ty = y + node_h * 0.5 + 4.5;
        out.push_str(&format!(
            r##"<text x="{tx:.1}" y="{ty:.1}" text-anchor="middle" font-family="PingFang SC, -apple-system, sans-serif" font-size="12" font-weight="500" fill="{}">{}</text>"##,
            pal.text,
            escape_xml(&node.label)
        ));
    }

    out.push_str("</svg>");
    Ok(out)
}

fn render_sequence_svg(
    body_lines: &[&str],
    pal: crate::ui::theme::MermaidSvgPalette,
) -> Result<String, MermaidError> {
    let mut actors: Vec<String> = Vec::new();
    let mut messages: Vec<(usize, usize, String, bool)> = Vec::new();

    for raw_line in body_lines {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("participant ") {
            let name = rest.split(" as ").next().unwrap_or(rest).trim();
            if !name.is_empty() && !actors.iter().any(|a| a == name) {
                actors.push(name.to_owned());
            }
            continue;
        }
        for (arrow, dashed) in [("-->>", true), ("->>", false), ("-->", true), ("->", false)] {
            if let Some(idx) = line.find(arrow) {
                let from = line[..idx].trim();
                let after = line[idx + arrow.len()..].trim();
                let (to, msg) = after
                    .split_once(':')
                    .map(|(t, m)| (t.trim(), m.trim()))
                    .unwrap_or((after, ""));
                if from.is_empty() || to.is_empty() {
                    continue;
                }
                if !actors.iter().any(|a| a == from) {
                    actors.push(from.to_owned());
                }
                if !actors.iter().any(|a| a == to) {
                    actors.push(to.to_owned());
                }
                if let (Some(fi), Some(ti)) = (
                    actors.iter().position(|a| a == from),
                    actors.iter().position(|a| a == to),
                ) {
                    messages.push((fi, ti, msg.to_owned(), dashed));
                }
                break;
            }
        }
    }

    if actors.is_empty() {
        return Err(MermaidError::SyntaxInvalid(
            "sequence diagram has no participants".to_owned(),
        ));
    }

    let col_w: f32 = 148.0;
    let pad: f32 = 20.0;
    let svg_w = pad * 2.0 + (actors.len() as f32) * col_w;
    let svg_h = 84.0 + (messages.len().max(1) as f32) * 34.0;

    let mut out = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {svg_w:.0} {svg_h:.0}" width="{svg_w:.0}" height="{svg_h:.0}"><defs><marker id="seq-arrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="{}"/></marker></defs><rect x="0" y="0" width="{svg_w:.0}" height="{svg_h:.0}" rx="10" fill="{}"/>"##,
        pal.edge, pal.background
    );

    for (i, actor) in actors.iter().enumerate() {
        let cx = pad + (i as f32 + 0.5) * col_w;
        out.push_str(&format!(
            r##"<line x1="{cx:.1}" y1="46" x2="{cx:.1}" y2="{:.1}" stroke="{}" stroke-dasharray="3 3"/>"##,
            svg_h - 14.0,
            pal.node_stroke
        ));
        out.push_str(&format!(
            r##"<rect x="{:.1}" y="14" width="116" height="30" rx="8" fill="{}" stroke="{}" stroke-width="1.2"/><text x="{cx:.1}" y="33" text-anchor="middle" font-family="PingFang SC, -apple-system, sans-serif" font-size="12" font-weight="600" fill="{}">{}</text>"##,
            cx - 58.0,
            pal.node_fill,
            pal.node_stroke,
            pal.text,
            escape_xml(actor)
        ));
    }

    for (idx, (fi, ti, label, dashed)) in messages.iter().enumerate() {
        let y = 72.0 + (idx as f32) * 32.0;
        let x1 = pad + (*fi as f32 + 0.5) * col_w;
        let x2 = pad + (*ti as f32 + 0.5) * col_w;
        let dash = if *dashed {
            r#" stroke-dasharray="4 3""#
        } else {
            ""
        };
        out.push_str(&format!(
            r##"<line x1="{x1:.1}" y1="{y:.1}" x2="{x2:.1}" y2="{y:.1}" stroke="{}" stroke-width="1.4"{dash} marker-end="url(#seq-arrow)"/>"##,
            pal.edge
        ));
        if !label.is_empty() {
            let lx = (x1 + x2) * 0.5;
            out.push_str(&format!(
                r##"<text x="{lx:.1}" y="{:.1}" text-anchor="middle" font-family="PingFang SC, -apple-system, sans-serif" font-size="11" fill="{}">{}</text>"##,
                y - 6.0,
                pal.muted_text,
                escape_xml(label)
            ));
        }
    }

    out.push_str("</svg>");
    Ok(out)
}

fn render_pie_svg(
    body_lines: &[&str],
    pal: crate::ui::theme::MermaidSvgPalette,
) -> Result<String, MermaidError> {
    let mut slices: Vec<(String, f64)> = Vec::new();
    for line in body_lines {
        if let Some((lbl, val)) = line.split_once(':') {
            let clean_lbl = lbl.trim().trim_matches('"');
            if let Ok(num) = val.trim().parse::<f64>()
                && num > 0.0
                && !clean_lbl.is_empty()
            {
                slices.push((clean_lbl.to_owned(), num));
            }
        }
    }
    if slices.is_empty() {
        return Err(MermaidError::SyntaxInvalid("pie has no slices".to_owned()));
    }
    let total: f64 = slices.iter().map(|(_, v)| *v).sum();
    let svg_w = 420.0;
    let svg_h = 36.0 + (slices.len() as f32) * 26.0;
    let mut out = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {svg_w:.0} {svg_h:.0}" width="{svg_w:.0}" height="{svg_h:.0}"><rect x="0" y="0" width="{svg_w:.0}" height="{svg_h:.0}" rx="10" fill="{}"/>"##,
        pal.background
    );
    for (idx, (label, val)) in slices.iter().enumerate() {
        let y = 18.0 + (idx as f32) * 26.0;
        let pct = (*val / total) * 100.0;
        let bar_w = ((*val / total) * 220.0).max(6.0);
        out.push_str(&format!(
            r##"<text x="16" y="{:.1}" font-family="PingFang SC, sans-serif" font-size="11.5" fill="{}">{}</text><rect x="148" y="{:.1}" width="{bar_w:.1}" height="12" rx="6" fill="{}" stroke="{}"/><text x="378" y="{:.1}" text-anchor="end" font-family="PingFang SC, sans-serif" font-size="11" fill="{}">{pct:.0}%</text>"##,
            y + 11.0,
            pal.text,
            escape_xml(label),
            y + 1.0,
            pal.accent_fill,
            pal.node_stroke,
            y + 11.0,
            pal.muted_text
        ));
    }
    out.push_str("</svg>");
    Ok(out)
}

fn render_native_mermaid_fallback(source: &str, theme: FrostTheme) -> Option<View> {
    let p = theme.palette();
    let lines: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .collect();
    let header = lines.first().copied()?.to_ascii_lowercase();
    if !(header.starts_with("flowchart")
        || header.starts_with("graph")
        || header.starts_with("statediagram"))
    {
        return None;
    }

    let mut nodes: Vec<FlowNode> = Vec::new();
    let mut edges: Vec<FlowEdge> = Vec::new();
    for raw_line in &lines[1..] {
        let line = raw_line.trim().trim_end_matches(';');
        if line.is_empty()
            || line.starts_with("subgraph")
            || line == "end"
            || line.starts_with("style ")
            || line.starts_with("classDef ")
        {
            continue;
        }
        if let Some((lhs, rhs, label, dashed)) = split_edge_line(line)
            && let (Some(a), Some(b)) = (parse_node_token(lhs), parse_node_token(rhs))
        {
            if !nodes.iter().any(|n| n.id == a.id) {
                nodes.push(a.clone());
            }
            if !nodes.iter().any(|n| n.id == b.id) {
                nodes.push(b.clone());
            }
            edges.push(FlowEdge {
                from: a.id,
                to: b.id,
                label: label.map(str::to_owned),
                dashed,
            });
        }
    }
    if nodes.is_empty() {
        return None;
    }

    // Compute topological depth layer for each node (same algorithm as SVG layout).
    let mut depth: HashMap<String, usize> = nodes.iter().map(|n| (n.id.clone(), 0usize)).collect();
    for _ in 0..nodes.len().min(16) {
        let mut changed = false;
        for edge in &edges {
            let d_from = depth.get(&edge.from).copied().unwrap_or(0);
            let d_to = depth.get(&edge.to).copied().unwrap_or(0);
            if d_from + 1 > d_to && d_from < 12 {
                depth.insert(edge.to.clone(), d_from + 1);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let max_layer = depth.values().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<&FlowNode>> = vec![Vec::new(); max_layer + 1];
    for node in &nodes {
        let layer = depth.get(&node.id).copied().unwrap_or(0).min(max_layer);
        layers[layer].push(node);
    }

    let mut row = view()
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .bg(p.paper_base)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(10.0));

    for (layer_idx, group) in layers.iter().enumerate() {
        if layer_idx > 0 {
            row = row.child(peer_icon(PeerIconName::ArrowRight, 14.0, p.graphite_mute));
        }
        let mut col = view().flex_col().items_center().gap(px(6.0));
        for node in group {
            let radius = if node.pill { 999.0 } else { 8.0 };
            col = col.child(
                view()
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded(px(radius))
                    .bg(if layer_idx == 0 {
                        p.paper_sunken
                    } else {
                        p.paper_raised
                    })
                    .border_1()
                    .border_color(p.hairline_strong)
                    .child(
                        text(node.label.clone())
                            .text_size(px(FONT_SIZE_MICRO))
                            .font_weight(FontWeight::MEDIUM)
                            .whitespace_nowrap()
                            .text_color(p.graphite_base),
                    ),
            );
        }
        row = row.child(col);
    }

    Some(row)
}

/// Inline offline Mermaid diagram card rendered inside conversation messages.
/// Uses dual-key cache (`content_hash + FrostTheme`), borderless segmented
/// `预览 / 源码` switch, Airspace occlusion suspension, and graceful fallback on syntax error.
pub fn inline_mermaid_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    source: String,
    closed: bool,
    airspace: OverlayAirspaceCoordinator,
) -> View {
    let mode = signal(CanvasCardMode::Preview);
    let web_ref = element_ref();
    let bytes = source.len();
    let is_oversize = bytes > MAX_CANVAS_HTML_BYTES;
    let embedded_capture = RuntimeBridge::global().is_embedded_capture();
    let wv_avail = signal(false);
    if !embedded_capture {
        let _probe = spawn(async move {
            let avail = web_view_available().await;
            let _ = wv_avail.try_set(avail);
        });
    }

    let copy_src = source.clone();
    let size_badge = format_kb(bytes);
    let source_for_body = source.clone();

    raised_section_card(theme)
        .w_full()
        .flex_col()
        .child(dynamic(move || {
            let p = theme.get().palette();
            let dark = theme.get().is_dark();
            let copy_text = copy_src.clone();
            let size_str = size_badge.clone();

            view()
                .px(px(12.0))
                .py(px(8.0))
                .bg(p.paper_sunken)
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .min_w_0()
                        .child(crafted_object_icon(CraftedObjectKind::Canvas, 18.0, dark))
                        .child(
                            text(strings.mermaid_diagram_title)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(size_str)
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_mute),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink_0()
                        .when(closed && !is_oversize, |v| {
                            v.child(segmented_control(
                                theme,
                                mode,
                                vec![
                                    (
                                        CanvasCardMode::Preview,
                                        strings.canvas_preview_tab.to_owned(),
                                    ),
                                    (CanvasCardMode::Source, strings.canvas_source_tab.to_owned()),
                                ],
                            ))
                        })
                        .child(icon_button(
                            theme,
                            PeerIconName::Copy,
                            13.0,
                            26.0,
                            strings.code_copy_label,
                            || false,
                            move || {
                                drop(set_clipboard_text(copy_text.clone()));
                            },
                        )),
                )
        }))
        .child(dynamic(move || {
            let current_theme = theme.get();
            let p = current_theme.palette();

            if !closed {
                return view()
                    .p(px(12.0))
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        text(source_for_body.clone())
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_base),
                    )
                    .child(
                        text(strings.canvas_streaming_notice)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_soft),
                    );
            }

            if is_oversize {
                return view()
                    .p(px(12.0))
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        text(strings.canvas_oversize_notice)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.state_warn),
                    )
                    .child(
                        text(source_for_body.chars().take(1000).collect::<String>())
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_base),
                    );
            }

            if mode.get() == CanvasCardMode::Source {
                return view().p(px(12.0)).bg(p.paper_base).child(
                    text(source_for_body.clone())
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_base),
                );
            }

            if airspace.is_active() {
                return view()
                    .h(px(120.0))
                    .px(px(14.0))
                    .bg(p.paper_sunken)
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .child(peer_icon(PeerIconName::Monitor, 15.0, p.graphite_soft))
                    .child(
                        text(strings.canvas_airspace_paused)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                    );
            }

            match cached_mermaid_svg(&source_for_body, current_theme) {
                Ok(svg_doc) => {
                    if embedded_capture || !wv_avail.get() {
                        render_native_mermaid_fallback(&source_for_body, current_theme)
                            .unwrap_or_else(|| {
                                view()
                                    .p(px(10.0))
                                    .bg(p.paper_base)
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg(ImageSrc::svg_markup(&svg_doc)).w_full().h(px(100.0)),
                                    )
                            })
                    } else {
                        match build_mermaid_sandbox_html(&source_for_body, current_theme) {
                            Ok(html) => view().w_full().h(px(164.0)).child(
                                web_view_html(html, None)
                                    .incognito(true)
                                    .allow_navigation(Vec::<String>::new())
                                    .element_ref(&web_ref)
                                    .on_load(|_: &WebNavigation| {})
                                    .on_message(|raw: &str| {
                                        let _ = parse_canvas_message(raw);
                                    })
                                    .on_error(|_: &str| {})
                                    .flex_1(),
                            ),
                            Err(_) => view()
                                .p(px(10.0))
                                .bg(p.paper_base)
                                .child(svg(ImageSrc::svg_markup(&svg_doc)).w_full().h(px(128.0))),
                        }
                    }
                }
                Err(_) => view()
                    .p(px(12.0))
                    .bg(p.paper_base)
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        text(strings.mermaid_syntax_fallback)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.state_warn),
                    )
                    .child(
                        text(source_for_body.clone())
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_base),
                    ),
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mermaid_cache_hits_on_identical_content_and_theme_and_separates_themes() {
        let mut cache = MermaidRenderCache::default();
        let src = "flowchart LR\nA[输入] --> B[本地核心]\nB --> C[离线预览]";
        let paper_1 = cache
            .get_or_render(src, FrostTheme::Paper)
            .expect("paper 1");
        let paper_2 = cache
            .get_or_render(src, FrostTheme::Paper)
            .expect("paper 2");
        let dark_1 = cache
            .get_or_render(src, FrostTheme::Obsidian)
            .expect("obsidian 1");
        assert_eq!(paper_1, paper_2);
        assert_ne!(paper_1, dark_1);
        assert_eq!(cache.misses, 2);
        assert_eq!(cache.hits, 1);
        assert!(paper_1.contains("<svg"));
        assert!(paper_1.contains("本地核心"));
    }

    #[test]
    fn mermaid_sandbox_html_enforces_strict_csp_unique_128bit_nonce_and_zero_network() {
        let src = "sequenceDiagram\nUser->>Core: submitInput\nCore-->>User: streamText";
        let html1 = build_mermaid_sandbox_html(src, FrostTheme::Paper).expect("html1");
        let html2 = build_mermaid_sandbox_html(src, FrostTheme::Obsidian).expect("html2");
        assert_ne!(html1, html2);
        assert!(html1.contains("default-src 'none'"));
        assert!(html1.contains("connect-src 'none'"));
        assert!(html1.contains("frame-src 'none'"));
        assert!(!html1.contains("https://"));
        // The only `http://` string allowed in an offline SVG document is the XML namespace URI.
        let stripped_xmlns = html1.replace("http://www.w3.org/2000/svg", "");
        assert!(!stripped_xmlns.contains("http://"));

        let nonce1 = html1
            .split("nonce-")
            .nth(1)
            .and_then(|s| s.split('\'').next())
            .expect("nonce1");
        let nonce2 = html2
            .split("nonce-")
            .nth(1)
            .and_then(|s| s.split('\'').next())
            .expect("nonce2");
        assert_eq!(nonce1.len(), 32);
        assert_ne!(nonce1, nonce2);
    }

    #[test]
    fn invalid_mermaid_syntax_returns_clean_error_for_graceful_fallback() {
        let err = render_mermaid_svg_offline("not_a_mermaid_diagram ???", FrostTheme::Paper)
            .expect_err("invalid diagram must return error");
        assert!(matches!(err, MermaidError::SyntaxInvalid(_)));
    }
}
