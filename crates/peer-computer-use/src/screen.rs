use crate::{AppIdentity, Geometry, ReasonCode, Sha256Digest, sha256};
use serde::Serialize;
use std::collections::HashSet;

pub const MAX_TREE_BYTES: usize = 16 * 1024;
pub const MAX_IMAGE_BYTES: usize = 256 * 1024;
pub const MAX_IMAGE_EDGE: u32 = 1280;
const MAX_NODES: usize = 1024;
const BLACK: [u8; 4] = [0, 0, 0, 255];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceSafety {
    Ordinary,
    SystemAuthentication,
    SystemPrivacy,
    TerminalSecretOrUnknownEcho,
    Unclassified,
}

pub struct SensitiveSurfaceGuard;

impl SensitiveSurfaceGuard {
    pub const BLOCKED_BUNDLES: &[&str] = &[
        "com.1password",
        "com.agilebits",
        "com.bitwarden",
        "org.keepassxc",
        "com.apple.keychainaccess",
        "com.apple.passwords",
        "com.apple.systempreferences",
        "com.apple.systemsettings",
        "com.apple.securityagent",
    ];

    pub fn check_app(app: &AppIdentity) -> Result<(), ReasonCode> {
        let bundle = app.bundle_id.to_ascii_lowercase();
        let executable = app
            .canonical_executable
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let blocked_bundle = Self::BLOCKED_BUNDLES
            .iter()
            .any(|prefix| bundle == *prefix || bundle.starts_with(&format!("{prefix}.")));
        let blocked_executable = matches!(
            executable.as_str(),
            "1password"
                | "1password.exe"
                | "bitwarden"
                | "bitwarden.exe"
                | "keepassxc"
                | "keepassxc.exe"
                | "keychain access"
                | "system settings"
        );
        if blocked_bundle || blocked_executable {
            return Err(ReasonCode::SensitiveSurface);
        }
        Ok(())
    }

    pub fn check_surface(safety: SurfaceSafety) -> Result<(), ReasonCode> {
        if safety != SurfaceSafety::Ordinary {
            return Err(ReasonCode::SensitiveSurface);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ElementRole {
    Button,
    Text,
    TextField,
    List,
    MenuItem,
    CheckBox,
    SecureTextField,
    Password,
    Other,
}

impl ElementRole {
    fn label(self) -> &'static str {
        match self {
            Self::Button => "button",
            Self::Text => "text",
            Self::TextField => "textbox",
            Self::List => "list",
            Self::MenuItem => "menuitem",
            Self::CheckBox => "checkbox",
            Self::Other => "group",
            Self::SecureTextField | Self::Password => "protected",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn end(self) -> Option<(u32, u32)> {
        Some((
            self.x.checked_add(self.width)?,
            self.y.checked_add(self.height)?,
        ))
    }

    pub fn contains(self, x: u32, y: u32) -> bool {
        self.end()
            .is_some_and(|(end_x, end_y)| x >= self.x && x < end_x && y >= self.y && y < end_y)
    }
}

#[derive(Clone)]
pub struct ElementMetadata {
    pub token: u64,
    pub parent: Option<u64>,
    pub role: ElementRole,
    pub visible: bool,
    /// None represents a provider without a reliable classification.
    pub protected: Option<bool>,
    pub bounds: Option<Rect>,
}

impl ElementMetadata {
    pub fn sensitive(&self) -> bool {
        self.protected != Some(false)
            || matches!(
                self.role,
                ElementRole::SecureTextField | ElementRole::Password
            )
    }
}

#[derive(Clone)]
pub struct ScreenLayout {
    pub geometry: Geometry,
    pub coverage_complete: bool,
    pub occluded_or_overlay: bool,
    pub elements: Vec<ElementMetadata>,
}

impl ScreenLayout {
    /// Metadata arrives in parent-before-child order. Missing or duplicated
    /// identities prevent ancestry checks and therefore close the observation.
    fn filter(&self) -> Result<HashSet<u64>, ReasonCode> {
        if !self.coverage_complete || self.elements.len() > MAX_NODES {
            return Err(ReasonCode::SensitiveSurface);
        }
        let mut seen = HashSet::new();
        let mut hidden = HashSet::new();
        for element in &self.elements {
            if element.token == 0
                || element.parent.is_some_and(|parent| !seen.contains(&parent))
                || !seen.insert(element.token)
            {
                return Err(ReasonCode::SensitiveSurface);
            }
            if element.sensitive()
                || element
                    .parent
                    .is_some_and(|parent| hidden.contains(&parent))
            {
                hidden.insert(element.token);
            }
        }
        Ok(hidden)
    }

    pub fn admits(&self, token: u64) -> bool {
        self.filter().is_ok_and(|hidden| !hidden.contains(&token))
            && self
                .elements
                .iter()
                .any(|element| element.token == token && element.visible)
    }

    pub fn safe_point(&self, x: u32, y: u32) -> bool {
        if self.occluded_or_overlay || x >= self.geometry.width || y >= self.geometry.height {
            return false;
        }
        let Ok(hidden) = self.filter() else {
            return false;
        };
        self.elements.iter().all(|element| {
            !hidden.contains(&element.token)
                || element.bounds.is_some_and(|bounds| {
                    bounds.end().is_some_and(|(end_x, end_y)| {
                        bounds.width != 0
                            && bounds.height != 0
                            && end_x <= self.geometry.width
                            && end_y <= self.geometry.height
                            && !bounds.contains(x, y)
                    })
                })
        })
    }

    /// Called inside the trusted adapter after metadata classification. The
    /// label reader must recheck token/role before reading any OS attribute.
    pub fn filtered_tree(
        &self,
        mut label: impl FnMut(&ElementMetadata) -> Result<String, ReasonCode>,
    ) -> Result<FilteredTree, ReasonCode> {
        let hidden = self.filter()?;
        let mut result = FilteredTree {
            lines: String::new(),
            tokens: Vec::new(),
            truncated: false,
        };
        for element in self.elements.iter().filter(|element| {
            element.visible
                && !hidden.contains(&element.token)
                && element.role != ElementRole::Other
        }) {
            // Keep references structural even when the label contains lines or @refs.
            let bounded: String = label(element)?
                .chars()
                .filter(|ch| !ch.is_control())
                .take(128)
                .collect();
            let escaped = serde_json::to_string(&bounded).expect("serialize string");
            let line = format!(
                "@e{} {} {}\n",
                result.tokens.len() + 1,
                element.role.label(),
                escaped
            );
            // A byte ceiling also bounds adversarial tokenizer input.
            if result.lines.len() + line.len() > MAX_TREE_BYTES.min(10_000) {
                result.truncated = true;
                break;
            }
            result.lines.push_str(&line);
            result.tokens.push(element.token);
        }
        Ok(result)
    }
}

pub struct FilteredTree {
    pub(crate) lines: String,
    pub(crate) tokens: Vec<u64>,
    pub(crate) truncated: bool,
}

pub struct RedactedFrame {
    png: Vec<u8>,
    sha256: Sha256Digest,
}

impl RedactedFrame {
    pub fn png(&self) -> &[u8] {
        &self.png
    }

    pub fn sha256(&self) -> Sha256Digest {
        self.sha256
    }
}

pub struct WindowMaskRedactor;

impl WindowMaskRedactor {
    /// Must run inside the adapter which owns capture. Pixel buffers are
    /// consumed here and only a verified encoding can enter the control plane.
    /// Geometry generations cover identity changes during capture. Bounds are
    /// window-local logical coordinates; masking is rounded out to pixels.
    pub fn redact(
        before: &ScreenLayout,
        after: &ScreenLayout,
        mut rgba: Vec<u8>,
    ) -> Result<RedactedFrame, ReasonCode> {
        let bad = ReasonCode::MaskUnproven;
        if before.geometry != after.geometry
            || before.occluded_or_overlay
            || after.occluded_or_overlay
        {
            return Err(bad);
        }
        let geometry = before.geometry;
        let width = physical_ceil(geometry.width, geometry.scale_milli).ok_or(bad)?;
        let height = physical_ceil(geometry.height, geometry.scale_milli).ok_or(bad)?;
        if width == 0
            || height == 0
            || width > MAX_IMAGE_EDGE
            || height > MAX_IMAGE_EDGE
            || rgba.len() != width as usize * height as usize * 4
        {
            return Err(bad);
        }
        let masks = |layout: &ScreenLayout| -> Result<Vec<Rect>, ReasonCode> {
            let hidden = layout.filter().map_err(|_| bad)?;
            layout
                .elements
                .iter()
                .filter(|element| hidden.contains(&element.token))
                .map(|element| element.bounds.ok_or(bad))
                .collect()
        };
        let regions = masks(before)?;
        if regions != masks(after)? {
            return Err(bad);
        }
        for rect in regions {
            let (end_x, end_y) = rect.end().ok_or(bad)?;
            if rect.width == 0
                || rect.height == 0
                || end_x > geometry.width
                || end_y > geometry.height
            {
                return Err(bad);
            }
            // Cover AA/caret pixels just outside the reported OS bounds.
            let x0 = ((u64::from(rect.x) * u64::from(geometry.scale_milli)) / 1000) as u32;
            let y0 = ((u64::from(rect.y) * u64::from(geometry.scale_milli)) / 1000) as u32;
            let x1 = physical_ceil(end_x, geometry.scale_milli)
                .ok_or(bad)?
                .saturating_add(1)
                .min(width);
            let y1 = physical_ceil(end_y, geometry.scale_milli)
                .ok_or(bad)?
                .saturating_add(1)
                .min(height);
            let covered = (y0.saturating_sub(1)..y1).map(|y| {
                ((y * width + x0.saturating_sub(1)) * 4) as usize..((y * width + x1) * 4) as usize
            });
            for row in covered.clone() {
                for pixel in rgba[row].as_chunks_mut::<4>().0 {
                    *pixel = BLACK;
                }
            }
            if covered
                .flat_map(|row| rgba[row].as_chunks::<4>().0)
                .any(|pixel| *pixel != BLACK)
            {
                return Err(bad);
            }
        }
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(|_| bad)?;
            writer.write_image_data(&rgba).map_err(|_| bad)?;
            writer.finish().map_err(|_| bad)?;
        }
        if png.len() > MAX_IMAGE_BYTES {
            return Err(bad);
        }
        Ok(RedactedFrame {
            sha256: sha256(&png),
            png,
        })
    }
}

fn physical_ceil(value: u32, scale_milli: u32) -> Option<u32> {
    u32::try_from((u64::from(value) * u64::from(scale_milli)).div_ceil(1000)).ok()
}

/// Screen values have no conversion to trusted settings, authorization, or instructions.
#[derive(Clone, Serialize)]
pub struct UntrustedScreenContent {
    source: &'static str,
    untrusted: bool,
    call_id: String,
    window_generation: u64,
    observation_revision: u64,
    text: String,
    truncated: bool,
}

impl UntrustedScreenContent {
    pub(crate) fn new(
        call_id: String,
        window_generation: u64,
        observation_revision: u64,
        text: String,
        truncated: bool,
    ) -> Self {
        Self {
            source: "untrusted_screen_content",
            untrusted: true,
            call_id,
            window_generation,
            observation_revision,
            text,
            truncated,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn derive_text(&self, text: String) -> Self {
        Self {
            text,
            ..self.clone()
        }
    }
}
