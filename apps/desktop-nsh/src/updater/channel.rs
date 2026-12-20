//! ADR 61 update channel resolution, one-way `beta -> stable` graduation, and
//! strict SemVer 2.0.0 §11 comparison (ported 1:1 from `update-version.mjs` and
//! `update-github-provider.mjs`, zero external dependencies, zero panics).

#![forbid(unsafe_code)]

use std::cmp::Ordering;

/// User-configured update channel preference (ADR 61).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UpdateChannelPreference {
    /// Default ADR 61 mode: prerelease builds probe `stable` first to graduate
    /// one-way as soon as a newer stable ships, otherwise stay on `beta`;
    /// stable builds stay on `stable` exclusively.
    #[default]
    Auto,
    /// Explicit prerelease opt-in (`beta` feed only).
    Beta,
    /// Explicit stable pin (`stable` feed only).
    Stable,
}

impl UpdateChannelPreference {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Beta => "beta",
            Self::Stable => "stable",
        }
    }

    pub fn from_wire(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "beta" | "prerelease" | "rc" => Self::Beta,
            "stable" | "release" => Self::Stable,
            _ => Self::Auto,
        }
    }

    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Auto, true) => "自动（推荐）",
            (Self::Auto, false) => "Auto (Recommended)",
            (Self::Beta, true) => "Beta 预览",
            (Self::Beta, false) => "Beta",
            (Self::Stable, true) => "正式版",
            (Self::Stable, false) => "Stable",
        }
    }
}

/// Concrete feed manifest checked during an update pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedFeedChannel {
    Stable,
    Beta,
}

impl ResolvedFeedChannel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Stable, true) => "正式版",
            (Self::Stable, false) => "Stable",
            (Self::Beta, true) => "Beta 预览",
            (Self::Beta, false) => "Beta",
        }
    }
}

/// One ordered feed probe step returned by [`plan_channel_checks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelCheckStep {
    pub feed: ResolvedFeedChannel,
    /// `true` when finding a strictly newer version on this step triggers
    /// ADR 61 one-way graduation from a prerelease build to the stable line.
    pub marks_graduation: bool,
}

/// Parsed SemVer 2.0.0 identifier (numeric vs alphanumeric).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrereleaseId {
    Numeric(u64),
    AlphaNumeric(String),
}

impl Ord for PrereleaseId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            // SemVer §11.4.3: numeric identifiers always have lower precedence than non-numeric.
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Parsed SemVer 2.0.0 version (build metadata intentionally ignored in ordering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PrereleaseId>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let trimmed = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        if trimmed.is_empty() {
            return Err("empty version string".to_owned());
        }
        let without_build = match trimmed.find('+') {
            Some(idx) => &trimmed[..idx],
            None => trimmed,
        };
        let (core_part, pre_part) = match without_build.find('-') {
            Some(idx) => (&without_build[..idx], Some(&without_build[idx + 1..])),
            None => (without_build, None),
        };

        let core_segments: Vec<&str> = core_part.split('.').collect();
        if core_segments.is_empty() || core_segments.len() > 3 {
            return Err(format!("invalid version core: {raw}"));
        }

        let mut nums = [0u64; 3];
        for (idx, seg) in core_segments.iter().enumerate() {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("non-numeric version segment {seg:?} in {raw}"));
            }
            nums[idx] = seg
                .parse::<u64>()
                .map_err(|_| format!("version segment overflow in {raw}"))?;
        }

        let mut prerelease = Vec::new();
        if let Some(pre) = pre_part {
            if pre.is_empty() {
                return Err(format!("empty prerelease section in {raw}"));
            }
            for id in pre.split('.') {
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err(format!("invalid prerelease identifier {id:?} in {raw}"));
                }
                if id.bytes().all(|b| b.is_ascii_digit()) {
                    if id.len() > 1 && id.starts_with('0') {
                        return Err(format!(
                            "leading zero in numeric prerelease identifier {id:?} in {raw}"
                        ));
                    }
                    let num = id
                        .parse::<u64>()
                        .map_err(|_| format!("prerelease number overflow in {raw}"))?;
                    prerelease.push(PrereleaseId::Numeric(num));
                } else {
                    prerelease.push(PrereleaseId::AlphaNumeric(id.to_owned()));
                }
            }
        }

        Ok(Self {
            major: nums[0],
            minor: nums[1],
            patch: nums[2],
            prerelease,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }

    /// Returns `true` when the first prerelease identifier belongs to Peer's
    /// recognized preview lanes (`alpha`, `beta`, or `rc`, case-insensitive).
    pub fn is_preview_lane(&self) -> bool {
        matches!(
            self.prerelease.first(),
            Some(PrereleaseId::AlphaNumeric(lane))
                if matches!(lane.to_ascii_lowercase().as_str(), "alpha" | "beta" | "rc")
        )
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    // SemVer §11.3: a normal version has higher precedence than a pre-release version.
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => self.prerelease.cmp(&other.prerelease),
                },
            )
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Strictly compares two SemVer strings according to SemVer 2.0.0 §11.
pub fn compare_versions(a: &str, b: &str) -> Result<Ordering, String> {
    let va = SemVer::parse(a)?;
    let vb = SemVer::parse(b)?;
    Ok(va.cmp(&vb))
}

/// Returns `true` iff `candidate` is strictly newer than `current` (prevents downgrades
/// and equal-version re-installs).
pub fn is_newer_version(candidate: &str, current: &str) -> Result<bool, String> {
    Ok(compare_versions(candidate, current)? == Ordering::Greater)
}

/// Returns `true` when `version` carries a prerelease identifier (`-alpha`, `-beta`, `-rc`).
pub fn is_prerelease(version: &str) -> bool {
    SemVer::parse(version).is_ok_and(|v| v.is_prerelease())
}

/// Computes the ordered ADR 61 feed check plan for `(pref, current_version)`:
/// - `Auto` on a prerelease build (`0.1.0-rc.55`, `0.2.0-rc.1`):
///   1. Probe `stable` first (`marks_graduation = true`);
///   2. If no strictly newer stable exists, fall back to `beta`.
/// - `Auto` on a stable build (`0.2.0`): probe `stable` only (never auto-downgrade or jump to beta).
/// - `Beta`: probe `beta` only.
/// - `Stable`: probe `stable` only.
pub fn plan_channel_checks(
    pref: UpdateChannelPreference,
    current_version: &str,
) -> Vec<ChannelCheckStep> {
    match pref {
        UpdateChannelPreference::Auto => {
            if is_prerelease(current_version) {
                vec![
                    ChannelCheckStep {
                        feed: ResolvedFeedChannel::Stable,
                        marks_graduation: true,
                    },
                    ChannelCheckStep {
                        feed: ResolvedFeedChannel::Beta,
                        marks_graduation: false,
                    },
                ]
            } else {
                vec![ChannelCheckStep {
                    feed: ResolvedFeedChannel::Stable,
                    marks_graduation: false,
                }]
            }
        }
        UpdateChannelPreference::Beta => vec![ChannelCheckStep {
            feed: ResolvedFeedChannel::Beta,
            marks_graduation: false,
        }],
        UpdateChannelPreference::Stable => vec![ChannelCheckStep {
            feed: ResolvedFeedChannel::Stable,
            marks_graduation: false,
        }],
    }
}

/// Returns `true` when the resolved update represents an ADR 61 one-way graduation
/// from a prerelease build onto a strictly newer stable release.
pub fn is_graduation_upgrade(
    pref: UpdateChannelPreference,
    current_version: &str,
    resolved_feed: ResolvedFeedChannel,
    candidate_version: &str,
) -> bool {
    pref == UpdateChannelPreference::Auto
        && is_prerelease(current_version)
        && resolved_feed == ResolvedFeedChannel::Stable
        && !is_prerelease(candidate_version)
        && is_newer_version(candidate_version, current_version).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering_covers_rc_beta_alpha_and_stable_graduation() {
        assert_eq!(
            compare_versions("0.1.0-rc.55", "0.2.0-rc.1"),
            Ok(Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.2.0-rc.1", "0.2.0-rc.2"),
            Ok(Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.2.0-rc.2", "0.2.0-rc.10"),
            Ok(Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.2.0-alpha.1", "0.2.0-beta.1"),
            Ok(Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.2.0-beta.9", "0.2.0-rc.1"),
            Ok(Ordering::Less)
        );
        assert_eq!(compare_versions("0.2.0-rc.1", "0.2.0"), Ok(Ordering::Less));
        assert_eq!(
            compare_versions("0.2.0", "0.2.0+build.42"),
            Ok(Ordering::Equal)
        );
        assert!(!is_newer_version("0.2.0-rc.1", "0.2.0").unwrap());
        assert!(!is_newer_version("0.2.0", "0.2.0").unwrap());
        assert!(is_newer_version("0.2.0", "0.2.0-rc.1").unwrap());
        assert!(SemVer::parse("v0.2.0-alpha.1").unwrap().is_preview_lane());
        assert!(SemVer::parse("v0.2.0-beta.2").unwrap().is_preview_lane());
        assert!(SemVer::parse("v0.2.0-rc.1").unwrap().is_preview_lane());
        assert!(SemVer::parse("v0.2.0-RC.3").unwrap().is_preview_lane());
        assert!(!SemVer::parse("v0.2.0").unwrap().is_preview_lane());
        assert!(!SemVer::parse("v0.2.0-nightly.1").unwrap().is_preview_lane());
    }

    #[test]
    fn adr61_channel_plan_graduates_prerelease_one_way_to_stable() {
        let auto_rc = plan_channel_checks(UpdateChannelPreference::Auto, "0.2.0-rc.1");
        assert_eq!(
            auto_rc,
            vec![
                ChannelCheckStep {
                    feed: ResolvedFeedChannel::Stable,
                    marks_graduation: true,
                },
                ChannelCheckStep {
                    feed: ResolvedFeedChannel::Beta,
                    marks_graduation: false,
                },
            ]
        );

        let auto_stable = plan_channel_checks(UpdateChannelPreference::Auto, "0.2.0");
        assert_eq!(
            auto_stable,
            vec![ChannelCheckStep {
                feed: ResolvedFeedChannel::Stable,
                marks_graduation: false,
            }]
        );

        assert_eq!(
            plan_channel_checks(UpdateChannelPreference::Beta, "0.2.0"),
            vec![ChannelCheckStep {
                feed: ResolvedFeedChannel::Beta,
                marks_graduation: false,
            }]
        );
        assert_eq!(
            plan_channel_checks(UpdateChannelPreference::Stable, "0.2.0-rc.1"),
            vec![ChannelCheckStep {
                feed: ResolvedFeedChannel::Stable,
                marks_graduation: false,
            }]
        );

        assert!(is_graduation_upgrade(
            UpdateChannelPreference::Auto,
            "0.2.0-rc.1",
            ResolvedFeedChannel::Stable,
            "0.2.0"
        ));
        assert!(!is_graduation_upgrade(
            UpdateChannelPreference::Auto,
            "0.2.0-rc.1",
            ResolvedFeedChannel::Beta,
            "0.2.0-rc.2"
        ));
    }
}
