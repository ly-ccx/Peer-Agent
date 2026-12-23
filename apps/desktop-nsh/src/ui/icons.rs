//! Complete Frost v2 SVG icon library (zero Emoji / zero Unicode symbol glyphs):
//! - All 99 named `PeerIconName` variants (98 distinct glyphs + `ArrowLeft` alias)
//!   ported 1:1 from `apps/desktop/renderer/src/ui/icons/PeerIcon.tsx`.
//! - All 8 layered `CraftedObjectIcon` artworks (`markdown`, `diff`, `terminal`,
//!   `pr`, `screenshot`, `canvas`, `matter`, `browser`) with Paper/Obsidian palettes.
//! - All 47 official vendored ACP runtime brand SVGs (`assets/runtime-icons/*.svg`)
//!   plus Peer Native Cat and neutral ACP Cube (49 executor marks total).

#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    sync::{OnceLock, RwLock},
};

use nsh_core::{
    color::Hsla,
    element::{ImageSrc, View, svg},
    geometry::px,
    prelude::*,
};

/// All 99 icon names from `apps/desktop/renderer/src/ui/icons/PeerIcon.tsx`
/// (98 distinct icon paths + `ArrowLeft` alias for `Back`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeerIconName {
    Download,
    Pin,
    Package,
    Trash,
    Grip,
    Wrench,
    Calendar,
    Home,
    PinFilled,
    RestoreHistory,
    ZoomOut,
    ZoomIn,
    Target,
    FolderPlus,
    FilePlus,
    Monitor,
    Play,
    Loader,
    Globe,
    Folder,
    Back,
    ArrowLeft,
    Plus,
    Close,
    ChevronDown,
    ChevronUp,
    ChevronLeft,
    ChevronRight,
    ArrowUpRight,
    Send,
    ArrowDown,
    ArrowUp,
    StatusDot,
    Brain,
    Terminal,
    Hand,
    ShieldAlert,
    Info,
    Copy,
    Quote,
    Reply,
    FileText,
    Image,
    UserRound,
    Stop,
    Settings,
    UsageChart,
    UsagePeer,
    UsageCodex,
    UsageClaude,
    UsageAntigravity,
    UsageVendor,
    History,
    HistoryLog,
    Clock,
    ListPanel,
    Lock,
    GitBranch,
    Search,
    Shuffle,
    Repeat,
    Refresh,
    Pencil,
    ExternalLink,
    Blocks,
    AgentOrbit,
    AgentBloom,
    AgentPrism,
    AgentWeave,
    AgentSpark,
    AgentFacet,
    AgentLeaf,
    AgentKnot,
    Check,
    Minus,
    Circle,
    Pause,
    Warning,
    Ellipsis,
    Archive,
    Star,
    ArrowRight,
    PanelRight,
    PanelLeft,
    Maximize,
    Restore,
    ArrowRightOff,
    Bolt,
    Sun,
    Moon,
    MessageSquarePlus,
    PinOff,
    CheckCheck,
    FolderOpen,
    Users,
    Smartphone,
    QrCode,
    Wifi,
    ShieldCheck,
}

impl PeerIconName {
    /// All 99 `PeerIconName` enum variants (matching `PeerIcon.tsx`).
    pub const ALL: &'static [PeerIconName] = &[
        Self::Download,
        Self::Pin,
        Self::Package,
        Self::Trash,
        Self::Grip,
        Self::Wrench,
        Self::Calendar,
        Self::Home,
        Self::PinFilled,
        Self::RestoreHistory,
        Self::ZoomOut,
        Self::ZoomIn,
        Self::Target,
        Self::FolderPlus,
        Self::FilePlus,
        Self::Monitor,
        Self::Play,
        Self::Loader,
        Self::Globe,
        Self::Folder,
        Self::Back,
        Self::ArrowLeft,
        Self::Plus,
        Self::Close,
        Self::ChevronDown,
        Self::ChevronUp,
        Self::ChevronLeft,
        Self::ChevronRight,
        Self::ArrowUpRight,
        Self::Send,
        Self::ArrowDown,
        Self::ArrowUp,
        Self::StatusDot,
        Self::Brain,
        Self::Terminal,
        Self::Hand,
        Self::ShieldAlert,
        Self::Info,
        Self::Copy,
        Self::Quote,
        Self::Reply,
        Self::FileText,
        Self::Image,
        Self::UserRound,
        Self::Stop,
        Self::Settings,
        Self::UsageChart,
        Self::UsagePeer,
        Self::UsageCodex,
        Self::UsageClaude,
        Self::UsageAntigravity,
        Self::UsageVendor,
        Self::History,
        Self::HistoryLog,
        Self::Clock,
        Self::ListPanel,
        Self::Lock,
        Self::GitBranch,
        Self::Search,
        Self::Shuffle,
        Self::Repeat,
        Self::Refresh,
        Self::Pencil,
        Self::ExternalLink,
        Self::Blocks,
        Self::AgentOrbit,
        Self::AgentBloom,
        Self::AgentPrism,
        Self::AgentWeave,
        Self::AgentSpark,
        Self::AgentFacet,
        Self::AgentLeaf,
        Self::AgentKnot,
        Self::Check,
        Self::Minus,
        Self::Circle,
        Self::Pause,
        Self::Warning,
        Self::Ellipsis,
        Self::Archive,
        Self::Star,
        Self::ArrowRight,
        Self::PanelRight,
        Self::PanelLeft,
        Self::Maximize,
        Self::Restore,
        Self::ArrowRightOff,
        Self::Bolt,
        Self::Sun,
        Self::Moon,
        Self::MessageSquarePlus,
        Self::PinOff,
        Self::CheckCheck,
        Self::FolderOpen,
        Self::Users,
        Self::Smartphone,
        Self::QrCode,
        Self::Wifi,
        Self::ShieldCheck,
    ];

    /// All 98 distinct icon glyphs (excluding the `ArrowLeft` -> `Back` alias).
    pub const DISTINCT: &'static [PeerIconName] = &[
        Self::Download,
        Self::Pin,
        Self::Package,
        Self::Trash,
        Self::Grip,
        Self::Wrench,
        Self::Calendar,
        Self::Home,
        Self::PinFilled,
        Self::RestoreHistory,
        Self::ZoomOut,
        Self::ZoomIn,
        Self::Target,
        Self::FolderPlus,
        Self::FilePlus,
        Self::Monitor,
        Self::Play,
        Self::Loader,
        Self::Globe,
        Self::Folder,
        Self::Back,
        Self::Plus,
        Self::Close,
        Self::ChevronDown,
        Self::ChevronUp,
        Self::ChevronLeft,
        Self::ChevronRight,
        Self::ArrowUpRight,
        Self::Send,
        Self::ArrowDown,
        Self::ArrowUp,
        Self::StatusDot,
        Self::Brain,
        Self::Terminal,
        Self::Hand,
        Self::ShieldAlert,
        Self::Info,
        Self::Copy,
        Self::Quote,
        Self::Reply,
        Self::FileText,
        Self::Image,
        Self::UserRound,
        Self::Stop,
        Self::Settings,
        Self::UsageChart,
        Self::UsagePeer,
        Self::UsageCodex,
        Self::UsageClaude,
        Self::UsageAntigravity,
        Self::UsageVendor,
        Self::History,
        Self::HistoryLog,
        Self::Clock,
        Self::ListPanel,
        Self::Lock,
        Self::GitBranch,
        Self::Search,
        Self::Shuffle,
        Self::Repeat,
        Self::Refresh,
        Self::Pencil,
        Self::ExternalLink,
        Self::Blocks,
        Self::AgentOrbit,
        Self::AgentBloom,
        Self::AgentPrism,
        Self::AgentWeave,
        Self::AgentSpark,
        Self::AgentFacet,
        Self::AgentLeaf,
        Self::AgentKnot,
        Self::Check,
        Self::Minus,
        Self::Circle,
        Self::Pause,
        Self::Warning,
        Self::Ellipsis,
        Self::Archive,
        Self::Star,
        Self::ArrowRight,
        Self::PanelRight,
        Self::PanelLeft,
        Self::Maximize,
        Self::Restore,
        Self::ArrowRightOff,
        Self::Bolt,
        Self::Sun,
        Self::Moon,
        Self::MessageSquarePlus,
        Self::PinOff,
        Self::CheckCheck,
        Self::FolderOpen,
        Self::Users,
        Self::Smartphone,
        Self::QrCode,
        Self::Wifi,
        Self::ShieldCheck,
    ];

    /// Exact TypeScript union identifier from `PeerIcon.tsx`.
    pub const fn ts_name(self) -> &'static str {
        match self {
            Self::Download => "download",
            Self::Pin => "pin",
            Self::Package => "package",
            Self::Trash => "trash",
            Self::Grip => "grip",
            Self::Wrench => "wrench",
            Self::Calendar => "calendar",
            Self::Home => "home",
            Self::PinFilled => "pinFilled",
            Self::RestoreHistory => "restoreHistory",
            Self::ZoomOut => "zoomOut",
            Self::ZoomIn => "zoomIn",
            Self::Target => "target",
            Self::FolderPlus => "folderPlus",
            Self::FilePlus => "filePlus",
            Self::Monitor => "monitor",
            Self::Play => "play",
            Self::Loader => "loader",
            Self::Globe => "globe",
            Self::Folder => "folder",
            Self::Back => "back",
            Self::ArrowLeft => "arrowLeft",
            Self::Plus => "plus",
            Self::Close => "close",
            Self::ChevronDown => "chevronDown",
            Self::ChevronUp => "chevronUp",
            Self::ChevronLeft => "chevronLeft",
            Self::ChevronRight => "chevronRight",
            Self::ArrowUpRight => "arrowUpRight",
            Self::Send => "send",
            Self::ArrowDown => "arrowDown",
            Self::ArrowUp => "arrowUp",
            Self::StatusDot => "statusDot",
            Self::Brain => "brain",
            Self::Terminal => "terminal",
            Self::Hand => "hand",
            Self::ShieldAlert => "shieldAlert",
            Self::Info => "info",
            Self::Copy => "copy",
            Self::Quote => "quote",
            Self::Reply => "reply",
            Self::FileText => "fileText",
            Self::Image => "image",
            Self::UserRound => "userRound",
            Self::Stop => "stop",
            Self::Settings => "settings",
            Self::UsageChart => "usageChart",
            Self::UsagePeer => "usagePeer",
            Self::UsageCodex => "usageCodex",
            Self::UsageClaude => "usageClaude",
            Self::UsageAntigravity => "usageAntigravity",
            Self::UsageVendor => "usageVendor",
            Self::History => "history",
            Self::HistoryLog => "historyLog",
            Self::Clock => "clock",
            Self::ListPanel => "listPanel",
            Self::Lock => "lock",
            Self::GitBranch => "gitBranch",
            Self::Search => "search",
            Self::Shuffle => "shuffle",
            Self::Repeat => "repeat",
            Self::Refresh => "refresh",
            Self::Pencil => "pencil",
            Self::ExternalLink => "externalLink",
            Self::Blocks => "blocks",
            Self::AgentOrbit => "agentOrbit",
            Self::AgentBloom => "agentBloom",
            Self::AgentPrism => "agentPrism",
            Self::AgentWeave => "agentWeave",
            Self::AgentSpark => "agentSpark",
            Self::AgentFacet => "agentFacet",
            Self::AgentLeaf => "agentLeaf",
            Self::AgentKnot => "agentKnot",
            Self::Check => "check",
            Self::Minus => "minus",
            Self::Circle => "circle",
            Self::Pause => "pause",
            Self::Warning => "warning",
            Self::Ellipsis => "ellipsis",
            Self::Archive => "archive",
            Self::Star => "star",
            Self::ArrowRight => "arrowRight",
            Self::PanelRight => "panelRight",
            Self::PanelLeft => "panelLeft",
            Self::Maximize => "maximize",
            Self::Restore => "restore",
            Self::ArrowRightOff => "arrowRightOff",
            Self::Bolt => "bolt",
            Self::Sun => "sun",
            Self::Moon => "moon",
            Self::MessageSquarePlus => "messageSquarePlus",
            Self::PinOff => "pinOff",
            Self::CheckCheck => "checkCheck",
            Self::FolderOpen => "folderOpen",
            Self::Users => "users",
            Self::Smartphone => "smartphone",
            Self::QrCode => "qrCode",
            Self::Wifi => "wifi",
            Self::ShieldCheck => "shieldCheck",
        }
    }

    const fn is_compact_usage(self) -> bool {
        matches!(
            self,
            Self::UsageChart
                | Self::UsageCodex
                | Self::UsageClaude
                | Self::UsageAntigravity
                | Self::UsageVendor
        )
    }

    const fn inner_markup(self) -> &'static str {
        match self {
            Self::Download => {
                r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v9"/><path d="m8.5 12.5 3.5 3.5 3.5-3.5"/>"#
            }
            Self::Pin => r#"<path d="M16 12V4h1V2H7v2h1v8l-2 2v2h5.2v6h1.6v-6H18v-2l-2-2z"/>"#,
            Self::Package => {
                r#"<path d="M12 3 4 7v10l8 4 8-4V7l-8-4Z"/><path d="m4 7 8 4 8-4"/><path d="M12 11v10"/>"#
            }
            Self::Trash => {
                r#"<path d="M3 6h18"/><path d="M8 6V4h8v2"/><path d="m19 6-1 14H6L5 6"/><path d="M10 11v5M14 11v5"/>"#
            }
            Self::Grip => r#"<path d="M9 5h.01M15 5h.01M9 12h.01M15 12h.01M9 19h.01M15 19h.01"/>"#,
            Self::Wrench => {
                r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>"#
            }
            Self::Calendar => {
                r#"<path d="M8 2v3M16 2v3M4 9h16"/><rect x="3" y="4" width="18" height="17" rx="2"/><path d="m9 14 2 2 4-4"/>"#
            }
            Self::Home => {
                r#"<path d="M3 9.5 12 3l9 6.5V21a1 1 0 0 1-1 1h-5v-7h-6v7H4a1 1 0 0 1-1-1z"/>"#
            }
            Self::PinFilled => {
                r#"<path fill="currentColor" d="M8 3a1 1 0 0 0-.99 1.14L7.8 9.7l-2.5 2.5A1 1 0 0 0 5 12.9V15a1 1 0 0 0 1 1h5v6a1 1 0 1 0 2 0v-6h5a1 1 0 0 0 1-1v-2.1a1 1 0 0 0-.3-.7l-2.5-2.5 1.79-5.56A1 1 0 0 0 17 3H8Z"/>"#
            }
            Self::RestoreHistory => r#"<path d="M3 12a9 9 0 1 0 3-6.7"/><path d="M3 4v6h6"/>"#,
            Self::ZoomIn => {
                r#"<circle cx="11" cy="11" r="8"/><line x1="21" y1="21" x2="16.65" y2="16.65"/><line x1="11" y1="8" x2="11" y2="14"/><line x1="8" y1="11" x2="14" y2="11"/>"#
            }
            Self::ZoomOut => {
                r#"<circle cx="11" cy="11" r="8"/><line x1="21" y1="21" x2="16.65" y2="16.65"/><line x1="8" y1="11" x2="14" y2="11"/>"#
            }
            Self::Target => {
                r#"<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="5"/><circle cx="12" cy="12" r="1.5"/>"#
            }
            Self::FolderPlus => {
                r#"<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10H3zM9 13h6m-3-3v6"/>"#
            }
            Self::FilePlus => r#"<path d="M5 3h9l5 5v13H5zM14 3v5h5M9 14h6m-3-3v6"/>"#,
            Self::Monitor => {
                r#"<rect x="3" y="4" width="18" height="13" rx="1.5"/><path d="M8 21h8M12 17v4"/>"#
            }
            Self::Globe => {
                r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a17 17 0 0 1 0 18 17 17 0 0 1 0-18Z"/>"#
            }
            Self::Folder => {
                r#"<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/>"#
            }
            Self::Play => r#"<path d="m8 4 12 8-12 8z"/>"#,
            Self::Loader => {
                r#"<circle cx="12" cy="12" r="9" opacity=".22"/><path d="M12 3A9 9 0 0 1 21 12"/>"#
            }
            Self::Back | Self::ArrowLeft => r#"<path d="M19 12H5"/><path d="m12 19-7-7 7-7"/>"#,
            Self::Plus => r#"<path d="M12 5v14M5 12h14"/>"#,
            Self::Close => r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#,
            Self::StatusDot => {
                r#"<circle cx="12" cy="12" r="8" fill="currentColor" stroke="none"/>"#
            }
            Self::Brain => {
                r#"<path d="M12 6a3 3 0 0 0-5.8-1 4 4 0 0 0-2.6 6.4 4 4 0 0 0 2.6 6.6A3 3 0 0 0 12 19m0-13a3 3 0 0 1 5.8-1 4 4 0 0 1 2.6 6.4 4 4 0 0 1-2.6 6.6A3 3 0 0 1 12 19m0-13v13M6 11h2m8 0h2"/>"#
            }
            Self::Terminal => {
                r#"<rect x="3" y="4" width="18" height="16" rx="3"/><path d="m7 9 3 3-3 3m6 0h4"/>"#
            }
            Self::Hand => {
                r#"<path d="M18 11V6a2 2 0 0 0-2-2a2 2 0 0 0-2 2"/><path d="M14 10V4a2 2 0 0 0-2-2a2 2 0 0 0-2 2v2"/><path d="M10 10.5V6a2 2 0 0 0-2-2a2 2 0 0 0-2 2v8"/><path d="M18 8a2 2 0 1 1 4 0v6a8 8 0 0 1-8 8h-2c-2.8 0-4.5-.86-5.99-2.34l-3.6-3.6a2 2 0 0 1 2.83-2.82L7 15"/>"#
            }
            Self::ShieldAlert => {
                r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="M12 8v4M12 16h.01"/>"#
            }
            Self::Copy => {
                r#"<rect x="8.25" y="8.25" width="12" height="12" rx="2.7"/><path d="M15.75 8.25V5.7a1.95 1.95 0 0 0-1.95-1.95H5.7A1.95 1.95 0 0 0 3.75 5.7v8.1a1.95 1.95 0 0 0 1.95 1.95h2.55"/>"#
            }
            Self::Quote => {
                r#"<path d="M9.6 7.8H5.7a1.95 1.95 0 0 0-1.95 1.95v3.45a1.95 1.95 0 0 0 1.95 1.95h3.15v1.05c0 1.8-1.2 3-3.15 3.3"/><path d="M19.8 7.8h-3.9a1.95 1.95 0 0 0-1.95 1.95v3.45a1.95 1.95 0 0 0 1.95 1.95h3.15v1.05c0 1.8-1.2 3-3.15 3.3"/>"#
            }
            Self::Reply => r#"<path d="M9 14 4 9l5-5"/><path d="M20 20v-7a4 4 0 0 0-4-4H4"/>"#,
            Self::Info => r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v6m0-10v.01"/>"#,
            Self::FileText => {
                r#"<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><path d="M14 2v6h6M8 13h8m-8 4h6"/>"#
            }
            Self::Image => {
                r#"<rect x="3" y="3" width="18" height="18" rx="2"/><circle cx="9" cy="9" r="2"/><path d="m21 15-5-5L5 21"/>"#
            }
            Self::UserRound => r#"<circle cx="12" cy="8" r="5"/><path d="M20 21a8 8 0 0 0-16 0"/>"#,
            Self::Settings => {
                r#"<path d="M3 6h5m4 0h9M3 12h10m4 0h4M3 18h3m4 0h11"/><circle cx="10" cy="6" r="2"/><circle cx="15" cy="12" r="2"/><circle cx="8" cy="18" r="2"/>"#
            }
            Self::UsageChart => {
                r#"<path d="M2.2 12.8h11.6"/><path d="M3.2 10.2l3-3.2 2.4 2 4-4.5"/><path d="M10.4 4.5h2.2v2.2"/>"#
            }
            Self::UsagePeer => {
                r#"<path d="M5 9 7 4l3.5 3h3L17 4l2 5c.6 1.5.5 4.2-.2 5.8C17.8 17.2 15.2 18.5 12 18.5s-5.8-1.3-6.8-3.7C4.5 13.2 4.4 10.5 5 9Z" stroke-width="1.8"/>"#
            }
            Self::UsageCodex => {
                r#"<circle cx="8" cy="8" r="5.5" stroke-width="1.5"/><path d="M6.2 6 4.6 8l1.6 2m3.6-4 1.6 2-1.6 2" stroke-width="1.4"/>"#
            }
            Self::UsageClaude => {
                r#"<path d="M8 2.4v11.2M2.4 8h11.2M4.1 4.1l7.8 7.8m0-7.8-7.8 7.8"/>"#
            }
            Self::UsageAntigravity => {
                r#"<path d="M14.1452 14.6818C14.9937 15.3182 16.2664 14.894 15.0997 13.7273C11.5998 10.3333 12.3421 1 7.99366 1C3.64518 1 4.3876 10.3333 0.887603 13.7273C-0.385123 15 0.993664 15.3182 1.84215 14.6818C5.13002 12.4545 4.9179 8.5303 7.99366 8.5303C11.0694 8.5303 10.8573 12.4545 14.1452 14.6818Z" fill="currentColor" stroke="none"/>"#
            }
            Self::UsageVendor => {
                r#"<rect x="2.5" y="3.5" width="11" height="9" rx="2"/><path d="M2.5 6.8h11m-3.3 2.8h1.6"/>"#
            }
            Self::GitBranch => {
                r#"<circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="6" r="2"/><path d="M6 7v10m12-9a7 7 0 0 1-7 7H6"/>"#
            }
            Self::Clock => r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#,
            Self::ListPanel => {
                r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M7.5 9.5h9m-9 5h6"/>"#
            }
            Self::Lock => {
                r#"<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>"#
            }
            Self::History => r#"<path d="M3 10a9 9 0 1 1 2 8M3 4v6h6M12 7v5l3 2"/>"#,
            Self::HistoryLog => r#"<path d="M4 6h.5M4 12h.5M4 18h.5M10 6h10M10 12h10M10 18h10"/>"#,
            Self::Search => r#"<circle cx="10.5" cy="10.5" r="7.5"/><path d="m16 16 5 5"/>"#,
            Self::Shuffle => {
                r#"<path d="M3 7.5h3.6c1.95 0 3.3 1.2 4.8 3.6l1.2 1.8c1.5 2.4 2.85 3.6 4.8 3.6H21m-3.3-3.3 3.3 3.3-3.3 3.3M3 16.5h3.6c1.95 0 3.3-1.2 4.8-3.6m6.3-8.7L21 7.5l-3.3 3.3m-3.3-2.4c1.05-.6 1.95-.9 3-.9H21"/>"#
            }
            Self::Repeat => {
                r#"<path d="m17 2 4 4-4 4M3 11V8a2 2 0 0 1 2-2h16M7 22l-4-4 4-4m14-1v3a2 2 0 0 1-2 2H3"/>"#
            }
            Self::Refresh => r#"<path d="M20 10a8 8 0 1 0-.8 6M20 4v6h-6"/>"#,
            Self::Pencil => r#"<path d="m14.5 5.5 4 4M4 20l1-5L16 4a2.8 2.8 0 0 1 4 4L9 19Z"/>"#,
            Self::ExternalLink => {
                r#"<path d="M13 4h7v7m0-7-9 9m7 0v6a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h6"/>"#
            }
            Self::Blocks => {
                r#"<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><path d="M14 17.5h7m-3.5-3.5v7"/>"#
            }
            Self::AgentOrbit => {
                r#"<circle cx="12" cy="12" r="3"/><ellipse cx="12" cy="12" rx="10" ry="5" transform="rotate(-35 12 12)"/>"#
            }
            Self::AgentBloom => {
                r#"<path d="M12 12C2 12 2 2 7 3c4 0 5 5 5 9Zm0 0C12 2 22 2 21 7c0 4-5 5-9 5Zm0 0c10 0 10 10 5 9-4 0-5-5-5-9Zm0 0c0 10-10 10-9 5 0-4 5-5 9-5Z"/>"#
            }
            Self::AgentPrism => r#"<path d="m12 2 10 10-10 10L2 12Zm0 0v20M2 12h20"/>"#,
            Self::AgentWeave => {
                r#"<rect x="3" y="7" width="18" height="10" rx="5"/><rect x="7" y="3" width="10" height="18" rx="5"/>"#
            }
            Self::AgentSpark => r#"<path d="m12 2 3 7 7 3-7 3-3 7-3-7-7-3 7-3Z"/>"#,
            Self::AgentFacet => {
                r#"<path d="m12 2.5 8.5 4.75v9.5L12 21.5l-8.5-4.75v-9.5Zm0 9.5 8.5-4.75M12 12 3.5 7.25M12 12v9.5"/>"#
            }
            Self::AgentLeaf => {
                r#"<path d="M12 13C3 13 2 6 3 3c7-1 10 3 9 10Zm0 0c9 0 10-7 9-10-7-1-10 3-9 10Zm0 0v8m-5-4 5 4 5-4"/>"#
            }
            Self::AgentKnot => {
                r#"<rect x="3" y="3" width="12" height="12" rx="4"/><rect x="9" y="9" width="12" height="12" rx="4"/>"#
            }
            Self::Check => r#"<path d="m5 12 4 4L19 6"/>"#,
            Self::Minus => r#"<path d="M5 12h14"/>"#,
            Self::Circle => r#"<circle cx="12" cy="12" r="8"/>"#,
            Self::Pause => r#"<path d="M8 5v14M16 5v14"/>"#,
            Self::Warning => r#"<path d="m12 3 10 18H2Z"/><path d="M12 9v4m0 4h.01"/>"#,
            Self::Ellipsis => {
                r#"<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>"#
            }
            Self::Archive => {
                r#"<rect x="3" y="3" width="18" height="4" rx="1"/><path d="M5 7v14h14V7m-10 5h6"/>"#
            }
            Self::Star => {
                r#"<path fill="currentColor" d="m12 2 3 6 7 1-5 5 1 7-6-3-6 3 1-7-5-5 7-1Z"/>"#
            }
            Self::ArrowRight => r#"<path d="M4 12h16m-6-6 6 6-6 6"/>"#,
            Self::PanelRight => {
                r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M15 3v18"/>"#
            }
            Self::PanelLeft => {
                r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M9 3v18"/>"#
            }
            Self::Maximize => r#"<path d="M9 3H3v6M15 3h6v6M9 21H3v-6M15 21h6v-6"/>"#,
            Self::Restore => r#"<path d="M9 3v6H3M15 3v6h6M9 21v-6H3M15 21v-6h6"/>"#,
            Self::ArrowRightOff => r#"<path d="M4 12h10m2 0h4m-6-6 6 6-3 3M3 3l18 18"/>"#,
            Self::Bolt => r#"<path d="M13 2 4 14h7l-1 8 10-12h-7l0-8Z"/>"#,
            Self::Sun => {
                r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M4.93 4.93l1.41 1.41m11.32 11.32 1.41 1.41M2 12h2m16 0h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/>"#
            }
            Self::Moon => r#"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>"#,
            Self::Stop => r#"<rect x="5" y="5" width="14" height="14" rx="2"/>"#,
            Self::ChevronDown => r#"<path d="m6 9 6 6 6-6"/>"#,
            Self::ChevronUp => r#"<path d="m6 15 6-6 6 6"/>"#,
            Self::ChevronLeft => r#"<path d="m15 18-6-6 6-6"/>"#,
            Self::ChevronRight => r#"<path d="m9 6 6 6-6 6"/>"#,
            Self::ArrowUpRight => r#"<path d="M7 17 17 7M8 7h9v9"/>"#,
            Self::Send => r#"<path d="M12 19V5"/><path d="m5 12 7-7 7 7"/>"#,
            Self::ArrowUp => r#"<path d="M12 19V5m-6 6 6-6 6 6"/>"#,
            Self::ArrowDown => r#"<path d="M12 5v14"/><path d="m5 12 7 7 7-7"/>"#,
            Self::MessageSquarePlus => {
                r#"<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h7"/><path d="M16 5h6M19 2v6"/>"#
            }
            Self::PinOff => {
                r#"<path d="M12 17v5"/><path d="M15 9.34V7a1 1 0 0 1 1-1 1 1 0 0 0 1-1V4H7.89"/><path d="m2 2 20 20"/><path d="M9 9v1.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16h11"/>"#
            }
            Self::CheckCheck => r#"<path d="M18 6 7 17l-5-5"/><path d="m22 10-7.5 7.5L13 16"/>"#,
            Self::FolderOpen => {
                r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>"#
            }
            Self::Users => {
                r#"<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>"#
            }
            Self::Smartphone => {
                r#"<rect x="6" y="2.5" width="12" height="19" rx="2.6"/><path d="M10.5 18h3"/>"#
            }
            Self::QrCode => {
                r#"<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><path d="M14 14h3v3h-3zM18 18h3v3h-3zM14 20h2"/>"#
            }
            Self::Wifi => {
                r#"<path d="M5 12.55a11 11 0 0 1 14.08 0"/><path d="M8.53 16.11a6 6 0 0 1 6.95 0"/><circle cx="12" cy="19.5" r="1" fill="currentColor" stroke="none"/>"#
            }
            Self::ShieldCheck => {
                r#"<path d="M12 3 5 6v6c0 4.5 3 7.8 7 9 4-1.2 7-4.5 7-9V6l-7-3Z"/><path d="m9.5 12 1.8 1.8 3.6-3.8"/>"#
            }
        }
    }
}

/// Builds a deterministic SVG markup document for `name` with explicit `stroke_hex`
/// (or `"currentColor"` for theme-reactive `nsh_core::svg` rendering).
pub fn peer_icon_svg(name: PeerIconName, stroke_hex: &str) -> String {
    let view_box = if name.is_compact_usage() {
        "0 0 16 16"
    } else {
        "0 0 24 24"
    };
    let stroke_width = if name.is_compact_usage() { "1.45" } else { "2" };
    let inner = if stroke_hex == "currentColor" {
        name.inner_markup().to_owned()
    } else {
        name.inner_markup().replace("currentColor", stroke_hex)
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view_box}" fill="none" stroke="{stroke_hex}" stroke-width="{stroke_width}" stroke-linecap="round" stroke-linejoin="round">{inner}</svg>"#
    )
}

fn cached_peer_icon_src(name: PeerIconName) -> ImageSrc {
    static CACHE: OnceLock<RwLock<HashMap<PeerIconName, ImageSrc>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(guard) = map.read()
        && let Some(src) = guard.get(&name)
    {
        return src.clone();
    }
    let src = ImageSrc::svg_markup(&peer_icon_svg(name, "currentColor"));
    if let Ok(mut guard) = map.write() {
        guard.insert(name, src.clone());
    }
    src
}

/// Renders a crisp vector `PeerIcon` using `nsh_core::svg` with reactive color.
pub fn peer_icon(
    name: PeerIconName,
    size_pt: f32,
    color: impl IntoReactive<AdaptiveColor>,
) -> View {
    view()
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .child(
            svg(cached_peer_icon_src(name))
                .w(px(size_pt))
                .h(px(size_pt))
                .text_color(color),
        )
}

// ─────────────────────────────────────────────────────────────────────────────
// Layered CraftedObjectIcon (1:1 port of CraftedObjectIcon.tsx + tokens.css)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CraftedObjectKind {
    Markdown,
    Diff,
    Terminal,
    Pr,
    Screenshot,
    Canvas,
    Matter,
    Browser,
}

impl CraftedObjectKind {
    pub const ALL: &'static [CraftedObjectKind] = &[
        Self::Markdown,
        Self::Diff,
        Self::Terminal,
        Self::Pr,
        Self::Screenshot,
        Self::Canvas,
        Self::Matter,
        Self::Browser,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Markdown => "文档",
            Self::Diff => "变更",
            Self::Terminal => "终端",
            Self::Pr => "拉取请求",
            Self::Screenshot => "截图",
            Self::Canvas => "画布",
            Self::Matter => "任务书",
            Self::Browser => "浏览器",
        }
    }
}

/// Generates a deterministic 36×36 layered SVG for `CraftedObjectKind` matching
/// `CraftedObjectIcon.tsx` and `tokens.css:1134-1322`.
pub fn crafted_object_svg(kind: CraftedObjectKind, dark: bool) -> String {
    let (top, bottom, edge, glint, inner) = match (kind, dark) {
        (CraftedObjectKind::Markdown, false) => (
            "#EEF4FF",
            "#DCE9FF",
            "rgba(59,115,214,0.22)",
            "rgba(255,255,255,0.85)",
            r##"<defs><linearGradient id="co-g2" x1="9" y1="6" x2="27" y2="30" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#FFFFFF"/><stop offset="100%" stop-color="#F4F7FC"/></linearGradient></defs><path d="M10.5 7.5C10.5 6.67 11.17 6 12 6H20.6L26 11.4V27.5C26 28.33 25.33 29 24.5 29H12C11.17 29 10.5 28.33 10.5 27.5V7.5Z" fill="url(#co-g2)" stroke="rgba(59,115,214,0.24)" stroke-width="1"/><path d="M20.5 6V10.2C20.5 10.92 21.08 11.5 21.8 11.5H26L20.5 6Z" fill="#CFE0FF"/><rect x="13.5" y="13.5" width="8.5" height="1.8" rx="0.9" fill="#3C6FD6"/><rect x="13.5" y="17" width="9.5" height="1.5" rx="0.75" fill="rgba(60,111,214,0.34)"/><rect x="13.5" y="20" width="6.5" height="1.5" rx="0.75" fill="rgba(60,111,214,0.34)"/><rect x="13.2" y="23.2" width="10" height="3.8" rx="1.6" fill="rgba(59,115,214,0.14)"/>"##,
        ),
        (CraftedObjectKind::Markdown, true) => (
            "#243044",
            "#1B2332",
            "rgba(138,179,245,0.28)",
            "rgba(255,255,255,0.14)",
            r##"<defs><linearGradient id="co-g2" x1="9" y1="6" x2="27" y2="30" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#2D3A52"/><stop offset="100%" stop-color="#232D41"/></linearGradient></defs><path d="M10.5 7.5C10.5 6.67 11.17 6 12 6H20.6L26 11.4V27.5C26 28.33 25.33 29 24.5 29H12C11.17 29 10.5 28.33 10.5 27.5V7.5Z" fill="url(#co-g2)" stroke="rgba(180,206,250,0.28)" stroke-width="1"/><path d="M20.5 6V10.2C20.5 10.92 21.08 11.5 21.8 11.5H26L20.5 6Z" fill="#3D5073"/><rect x="13.5" y="13.5" width="8.5" height="1.8" rx="0.9" fill="#93B4E8"/><rect x="13.5" y="17" width="9.5" height="1.5" rx="0.75" fill="rgba(147,180,232,0.45)"/><rect x="13.5" y="20" width="6.5" height="1.5" rx="0.75" fill="rgba(147,180,232,0.45)"/><rect x="13.2" y="23.2" width="10" height="3.8" rx="1.6" fill="rgba(92,147,242,0.28)"/>"##,
        ),
        (CraftedObjectKind::Diff, false) => (
            "#F3F0FF",
            "#E4DDFE",
            "rgba(110,76,214,0.22)",
            "rgba(255,255,255,0.85)",
            r##"<rect x="7" y="8" width="22" height="20" rx="4.5" fill="#FFFFFF" stroke="rgba(110,76,214,0.20)"/><rect x="9.5" y="11.2" width="17" height="4.2" rx="1.5" fill="rgba(31,131,82,0.13)"/><path d="M11.6 13.3h2.4M12.8 12.1v2.4" stroke="#1F8352" stroke-width="1.35" stroke-linecap="round"/><rect x="16" y="12.6" width="8.2" height="1.4" rx="0.7" fill="#1F8352"/><rect x="11.5" y="17.4" width="11.5" height="1.4" rx="0.7" fill="rgba(110,76,214,0.34)"/><rect x="9.5" y="20.6" width="17" height="4.2" rx="1.5" fill="rgba(194,54,71,0.11)"/><path d="M11.6 22.7h2.4" stroke="#C23647" stroke-width="1.35" stroke-linecap="round"/><rect x="16" y="22" width="6.2" height="1.4" rx="0.7" fill="#C23647"/>"##,
        ),
        (CraftedObjectKind::Diff, true) => (
            "#2A2542",
            "#1E1B30",
            "rgba(167,145,255,0.30)",
            "rgba(255,255,255,0.14)",
            r##"<rect x="7" y="8" width="22" height="20" rx="4.5" fill="#26223A" stroke="rgba(181,149,255,0.28)"/><rect x="9.5" y="11.2" width="17" height="4.2" rx="1.5" fill="rgba(87,201,142,0.20)"/><path d="M11.6 13.3h2.4M12.8 12.1v2.4" stroke="#57C98E" stroke-width="1.35" stroke-linecap="round"/><rect x="16" y="12.6" width="8.2" height="1.4" rx="0.7" fill="#7CE0AA"/><rect x="11.5" y="17.4" width="11.5" height="1.4" rx="0.7" fill="rgba(181,149,255,0.45)"/><rect x="9.5" y="20.6" width="17" height="4.2" rx="1.5" fill="rgba(242,120,135,0.20)"/><path d="M11.6 22.7h2.4" stroke="#F27887" stroke-width="1.35" stroke-linecap="round"/><rect x="16" y="22" width="6.2" height="1.4" rx="0.7" fill="#F497A3"/>"##,
        ),
        (CraftedObjectKind::Terminal, false) => (
            "#2A2D36",
            "#1A1C23",
            "rgba(0,0,0,0.22)",
            "rgba(255,255,255,0.22)",
            r##"<circle cx="8" cy="8" r="1.2" fill="#FF5F57" opacity="0.85"/><circle cx="11.6" cy="8" r="1.2" fill="#FEBC2E" opacity="0.85"/><circle cx="15.2" cy="8" r="1.2" fill="#28C840" opacity="0.85"/><path d="M7 11.5h22" stroke="rgba(255,255,255,0.08)"/><path d="M9.5 16.5L13.5 19.5L9.5 22.5" stroke="#5CE09B" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><rect x="15.5" y="21.2" width="7" height="1.8" rx="0.9" fill="rgba(255,255,255,0.72)"/><circle cx="26.5" cy="25.5" r="5" fill="#23965E" stroke="#1A1C23" stroke-width="1.6"/><path d="M24.4 25.5L25.9 27L28.7 24.1" stroke="#FFFFFF" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"##,
        ),
        (CraftedObjectKind::Terminal, true) => (
            "#262A33",
            "#181A20",
            "rgba(255,255,255,0.16)",
            "rgba(255,255,255,0.22)",
            r##"<circle cx="8" cy="8" r="1.2" fill="#FF5F57" opacity="0.85"/><circle cx="11.6" cy="8" r="1.2" fill="#FEBC2E" opacity="0.85"/><circle cx="15.2" cy="8" r="1.2" fill="#28C840" opacity="0.85"/><path d="M7 11.5h22" stroke="rgba(255,255,255,0.08)"/><path d="M9.5 16.5L13.5 19.5L9.5 22.5" stroke="#5CE09B" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><rect x="15.5" y="21.2" width="7" height="1.8" rx="0.9" fill="rgba(255,255,255,0.72)"/><circle cx="26.5" cy="25.5" r="5" fill="#23965E" stroke="#1A1C23" stroke-width="1.6"/><path d="M24.4 25.5L25.9 27L28.7 24.1" stroke="#FFFFFF" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"##,
        ),
        (CraftedObjectKind::Pr, false) => (
            "#EBF9F1",
            "#D5F1E2",
            "rgba(31,131,82,0.24)",
            "rgba(255,255,255,0.88)",
            r##"<path d="M12.5 13.5V22.5" stroke="#1B7B4B" stroke-width="2.1" stroke-linecap="round"/><path d="M23.5 22.5V16.8C23.5 14.3 21.7 12.5 19.2 12.5H17.2" stroke="#32A26A" stroke-width="2.1" stroke-linecap="round"/><path d="M19.2 10.2L16.7 12.5L19.2 14.8" stroke="#32A26A" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12.5" cy="11" r="2.7" fill="#FFFFFF" stroke="#1B7B4B" stroke-width="2"/><circle cx="12.5" cy="25" r="2.7" fill="#FFFFFF" stroke="#1B7B4B" stroke-width="2"/><circle cx="23.5" cy="25" r="2.7" fill="#1B7B4B"/>"##,
        ),
        (CraftedObjectKind::Pr, true) => (
            "#1C352A",
            "#14261E",
            "rgba(87,201,142,0.30)",
            "rgba(255,255,255,0.14)",
            r##"<path d="M12.5 13.5V22.5" stroke="#5ED497" stroke-width="2.1" stroke-linecap="round"/><path d="M23.5 22.5V16.8C23.5 14.3 21.7 12.5 19.2 12.5H17.2" stroke="#8CE5B6" stroke-width="2.1" stroke-linecap="round"/><path d="M19.2 10.2L16.7 12.5L19.2 14.8" stroke="#8CE5B6" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12.5" cy="11" r="2.7" fill="#182D23" stroke="#5ED497" stroke-width="2"/><circle cx="12.5" cy="25" r="2.7" fill="#182D23" stroke="#5ED497" stroke-width="2"/><circle cx="23.5" cy="25" r="2.7" fill="#5ED497"/>"##,
        ),
        (CraftedObjectKind::Screenshot, false) => (
            "#FFF5E8",
            "#FDE5C8",
            "rgba(186,112,24,0.24)",
            "rgba(255,255,255,0.88)",
            r##"<rect x="7" y="9" width="22" height="18" rx="4" fill="#FFFFFF" stroke="rgba(186,112,24,0.24)"/><circle cx="13" cy="14.5" r="2.2" fill="#E8952E"/><path d="M8.5 24.5L15.2 18.2C15.8 17.6 16.8 17.6 17.4 18.2L20.5 21.3L22.6 19.4C23.2 18.9 24.1 18.9 24.6 19.5L27.5 24.5H8.5Z" fill="rgba(232,149,46,0.30)"/><path d="M8.5 24.5L15.2 18.2C15.8 17.6 16.8 17.6 17.4 18.2L23.5 24.5H8.5Z" fill="#D9821E" opacity="0.72"/>"##,
        ),
        (CraftedObjectKind::Screenshot, true) => (
            "#3B2C1C",
            "#2A1F14",
            "rgba(240,188,96,0.32)",
            "rgba(255,255,255,0.14)",
            r##"<rect x="7" y="9" width="22" height="18" rx="4" fill="#281F17" stroke="rgba(240,188,96,0.32)"/><circle cx="13" cy="14.5" r="2.2" fill="#F2BE63"/><path d="M8.5 24.5L15.2 18.2C15.8 17.6 16.8 17.6 17.4 18.2L20.5 21.3L22.6 19.4C23.2 18.9 24.1 18.9 24.6 19.5L27.5 24.5H8.5Z" fill="rgba(240,188,96,0.38)"/><path d="M8.5 24.5L15.2 18.2C15.8 17.6 16.8 17.6 17.4 18.2L23.5 24.5H8.5Z" fill="#E4A84E" opacity="0.72"/>"##,
        ),
        (CraftedObjectKind::Canvas, false) => (
            "#E9F8F9",
            "#D2EFF2",
            "rgba(24,126,128,0.23)",
            "rgba(255,255,255,0.88)",
            r##"<rect x="7" y="8.5" width="22" height="19" rx="4" fill="#FFFFFF" stroke="rgba(24,126,128,0.23)"/><rect x="9.5" y="11" width="6.5" height="14" rx="2" fill="rgba(20,122,125,0.14)"/><rect x="18" y="11" width="8.5" height="6" rx="2" fill="#147A7D" opacity="0.82"/><rect x="18" y="19" width="8.5" height="6" rx="2" fill="rgba(20,122,125,0.22)"/>"##,
        ),
        (CraftedObjectKind::Canvas, true) => (
            "#1B3338",
            "#132529",
            "rgba(87,196,198,0.30)",
            "rgba(255,255,255,0.14)",
            r##"<rect x="7" y="8.5" width="22" height="19" rx="4" fill="#172A2E" stroke="rgba(87,196,198,0.30)"/><rect x="9.5" y="11" width="6.5" height="14" rx="2" fill="rgba(90,201,204,0.22)"/><rect x="18" y="11" width="8.5" height="6" rx="2" fill="#5AC9CC" opacity="0.82"/><rect x="18" y="19" width="8.5" height="6" rx="2" fill="rgba(90,201,204,0.30)"/>"##,
        ),
        (CraftedObjectKind::Matter, false) => (
            "#EAF7F0",
            "#D4EFE1",
            "rgba(31,131,82,0.24)",
            "rgba(255,255,255,0.88)",
            r##"<defs><linearGradient id="co-g2" x1="7" y1="11" x2="29" y2="28" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#FFFFFF"/><stop offset="100%" stop-color="#F3FAF6"/></linearGradient></defs><path d="M8.5 11.5C8.5 10.1 9.6 9 11 9H16.2C17 9 17.7 9.4 18.2 10L19.4 11.5H25C26.4 11.5 27.5 12.6 27.5 14V16H8.5V11.5Z" fill="#26945E"/><rect x="7.5" y="12.5" width="21" height="15" rx="3.8" fill="url(#co-g2)" stroke="rgba(31,131,82,0.28)"/><circle cx="12.5" cy="17.8" r="2.2" fill="rgba(31,131,82,0.16)"/><path d="M11.6 17.8L12.3 18.5L13.6 17.1" stroke="#26945E" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/><rect x="16.5" y="17" width="8.5" height="1.6" rx="0.8" fill="#1F8352"/><circle cx="12.5" cy="22.8" r="1.8" stroke="rgba(31,131,82,0.35)" stroke-width="1.2"/><rect x="16.5" y="22.1" width="6.2" height="1.5" rx="0.75" fill="rgba(31,131,82,0.30)"/>"##,
        ),
        (CraftedObjectKind::Matter, true) => (
            "#20332C",
            "#16241F",
            "rgba(87,201,142,0.30)",
            "rgba(255,255,255,0.14)",
            r##"<defs><linearGradient id="co-g2" x1="7" y1="11" x2="29" y2="28" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#253D34"/><stop offset="100%" stop-color="#1C2E27"/></linearGradient></defs><path d="M8.5 11.5C8.5 10.1 9.6 9 11 9H16.2C17 9 17.7 9.4 18.2 10L19.4 11.5H25C26.4 11.5 27.5 12.6 27.5 14V16H8.5V11.5Z" fill="#41AD76"/><rect x="7.5" y="12.5" width="21" height="15" rx="3.8" fill="url(#co-g2)" stroke="rgba(94,212,151,0.36)"/><circle cx="12.5" cy="17.8" r="2.2" fill="rgba(94,212,151,0.24)"/><path d="M11.6 17.8L12.3 18.5L13.6 17.1" stroke="#41AD76" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/><rect x="16.5" y="17" width="8.5" height="1.6" rx="0.8" fill="#7CE0AA"/><circle cx="12.5" cy="22.8" r="1.8" stroke="rgba(140,229,182,0.45)" stroke-width="1.2"/><rect x="16.5" y="22.1" width="6.2" height="1.5" rx="0.75" fill="rgba(140,229,182,0.42)"/>"##,
        ),
        (CraftedObjectKind::Browser, false) => (
            "#ECF4FF",
            "#D7E7FF",
            "rgba(41,105,176,0.24)",
            "rgba(255,255,255,0.88)",
            r##"<circle cx="18" cy="18" r="9.5" fill="#FFFFFF" stroke="#2667AE" stroke-width="1.7"/><ellipse cx="18" cy="18" rx="4.4" ry="9.5" stroke="#2667AE" stroke-width="1.4" opacity="0.78"/><path d="M9 15h18M9 21h18" stroke="#2667AE" stroke-width="1.35" opacity="0.62"/>"##,
        ),
        (CraftedObjectKind::Browser, true) => (
            "#202E47",
            "#162134",
            "rgba(118,182,233,0.32)",
            "rgba(255,255,255,0.14)",
            r##"<circle cx="18" cy="18" r="9.5" fill="#1B2840" stroke="#79BAF0" stroke-width="1.7"/><ellipse cx="18" cy="18" rx="4.4" ry="9.5" stroke="#79BAF0" stroke-width="1.4" opacity="0.78"/><path d="M9 15h18M9 21h18" stroke="#79BAF0" stroke-width="1.35" opacity="0.62"/>"##,
        ),
    };
    let glint_path = if kind == CraftedObjectKind::Terminal {
        "M6 1.6h24"
    } else {
        "M5 1.5h26"
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 36 36" fill="none"><defs><linearGradient id="co-g1" x1="0" y1="0" x2="36" y2="36" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="{top}"/><stop offset="100%" stop-color="{bottom}"/></linearGradient></defs><rect x="1" y="1" width="34" height="34" rx="10" fill="url(#co-g1)" stroke="{edge}"/><path d="{glint_path}" stroke="{glint}" stroke-linecap="round"/>{inner}</svg>"#
    )
}

/// Renders a layered `CraftedObjectIcon` view.
pub fn crafted_object_icon(kind: CraftedObjectKind, size_pt: f32, dark: bool) -> View {
    static CACHE: OnceLock<RwLock<HashMap<(CraftedObjectKind, bool), ImageSrc>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let src = if let Ok(guard) = map.read()
        && let Some(hit) = guard.get(&(kind, dark))
    {
        hit.clone()
    } else {
        let built = ImageSrc::svg_markup(&crafted_object_svg(kind, dark));
        if let Ok(mut guard) = map.write() {
            guard.insert((kind, dark), built.clone());
        }
        built
    };
    view()
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .child(svg(src).w(px(size_pt)).h(px(size_pt)))
}

// ─────────────────────────────────────────────────────────────────────────────
// All 47 Official Vendored ACP Runtime Brand SVGs + Peer Cat + Neutral ACP Cube
// ─────────────────────────────────────────────────────────────────────────────

/// All 47 official vendored runtime brand SVG files embedded self-contained from
/// `apps/desktop-nsh/assets/runtime-icons/*.svg` (zero reverse dependency on `apps/desktop/`).
pub const RUNTIME_BRAND_SVGS: &[(&str, &str)] = &[
    (
        "agoragentic-acp",
        include_str!("../../assets/runtime-icons/agoragentic-acp.svg"),
    ),
    (
        "amp-acp",
        include_str!("../../assets/runtime-icons/amp-acp.svg"),
    ),
    (
        "antigravity-acp",
        include_str!("../../assets/runtime-icons/antigravity-acp.svg"),
    ),
    (
        "auggie",
        include_str!("../../assets/runtime-icons/auggie.svg"),
    ),
    (
        "autohand",
        include_str!("../../assets/runtime-icons/autohand.svg"),
    ),
    ("bob", include_str!("../../assets/runtime-icons/bob.svg")),
    (
        "claude-acp",
        include_str!("../../assets/runtime-icons/claude-acp.svg"),
    ),
    (
        "cline",
        include_str!("../../assets/runtime-icons/cline.svg"),
    ),
    (
        "codebuddy-code",
        include_str!("../../assets/runtime-icons/codebuddy-code.svg"),
    ),
    (
        "codex-acp",
        include_str!("../../assets/runtime-icons/codex-acp.svg"),
    ),
    (
        "cortex-code",
        include_str!("../../assets/runtime-icons/cortex-code.svg"),
    ),
    (
        "corust-agent",
        include_str!("../../assets/runtime-icons/corust-agent.svg"),
    ),
    (
        "crow-cli",
        include_str!("../../assets/runtime-icons/crow-cli.svg"),
    ),
    (
        "cursor",
        include_str!("../../assets/runtime-icons/cursor.svg"),
    ),
    (
        "deepagents",
        include_str!("../../assets/runtime-icons/deepagents.svg"),
    ),
    (
        "devin",
        include_str!("../../assets/runtime-icons/devin.svg"),
    ),
    (
        "dimcode",
        include_str!("../../assets/runtime-icons/dimcode.svg"),
    ),
    (
        "dirac",
        include_str!("../../assets/runtime-icons/dirac.svg"),
    ),
    (
        "factory-droid",
        include_str!("../../assets/runtime-icons/factory-droid.svg"),
    ),
    (
        "fast-agent",
        include_str!("../../assets/runtime-icons/fast-agent.svg"),
    ),
    (
        "gemini",
        include_str!("../../assets/runtime-icons/gemini.svg"),
    ),
    (
        "github-copilot-cli",
        include_str!("../../assets/runtime-icons/github-copilot-cli.svg"),
    ),
    (
        "gitlab-duo",
        include_str!("../../assets/runtime-icons/gitlab-duo.svg"),
    ),
    (
        "glm-acp-agent",
        include_str!("../../assets/runtime-icons/glm-acp-agent.svg"),
    ),
    (
        "goose",
        include_str!("../../assets/runtime-icons/goose.svg"),
    ),
    (
        "grok-build",
        include_str!("../../assets/runtime-icons/grok-build.svg"),
    ),
    ("harn", include_str!("../../assets/runtime-icons/harn.svg")),
    (
        "junie",
        include_str!("../../assets/runtime-icons/junie.svg"),
    ),
    ("kilo", include_str!("../../assets/runtime-icons/kilo.svg")),
    (
        "kimchi",
        include_str!("../../assets/runtime-icons/kimchi.svg"),
    ),
    ("kimi", include_str!("../../assets/runtime-icons/kimi.svg")),
    (
        "kimi-code",
        include_str!("../../assets/runtime-icons/kimi-code.svg"),
    ),
    ("kiro", include_str!("../../assets/runtime-icons/kiro.svg")),
    (
        "minimax-code",
        include_str!("../../assets/runtime-icons/minimax-code.svg"),
    ),
    (
        "minion-code",
        include_str!("../../assets/runtime-icons/minion-code.svg"),
    ),
    (
        "mistral-vibe",
        include_str!("../../assets/runtime-icons/mistral-vibe.svg"),
    ),
    (
        "muse-code",
        include_str!("../../assets/runtime-icons/muse-code.svg"),
    ),
    ("nova", include_str!("../../assets/runtime-icons/nova.svg")),
    (
        "opencode",
        include_str!("../../assets/runtime-icons/opencode.svg"),
    ),
    (
        "opencode-v2",
        include_str!("../../assets/runtime-icons/opencode-v2.svg"),
    ),
    ("omp", include_str!("../../assets/runtime-icons/omp.svg")),
    (
        "pi-acp",
        include_str!("../../assets/runtime-icons/pi-acp.svg"),
    ),
    (
        "poolside",
        include_str!("../../assets/runtime-icons/poolside.svg"),
    ),
    (
        "qoder",
        include_str!("../../assets/runtime-icons/qoder.svg"),
    ),
    (
        "qwen-code",
        include_str!("../../assets/runtime-icons/qwen-code.svg"),
    ),
    (
        "sigit",
        include_str!("../../assets/runtime-icons/sigit.svg"),
    ),
    (
        "stakpak",
        include_str!("../../assets/runtime-icons/stakpak.svg"),
    ),
    (
        "vtcode",
        include_str!("../../assets/runtime-icons/vtcode.svg"),
    ),
];

/// Small monochrome engine mark. The startup aperture has its own full-size artwork.
pub const PEER_EXECUTOR_SVG: &str = include_str!("../../assets/tray/trayTemplate.svg");
#[test]
fn peer_engine_and_startup_use_distinct_original_assets() {
    assert_eq!(
        runtime_brand_svg("peer"),
        Some(include_str!("../../assets/tray/trayTemplate.svg"))
    );
    let splash = include_str!("startup.rs");
    assert!(splash.contains(r#"const CAT: &str = include_str!("brand_startup.d");"#));
    assert!(splash.contains(".fill_svg(CAT)") && splash.contains(".stroke_svg(CAT)"));
    assert!(!splash.contains("PEER_EXECUTOR_SVG") && !splash.contains("TRAY_IDLE_SVG"));
}

/// Neutral cube for a custom ACP engine with no official registry mark (`ExecutorIcon.tsx:69`).
pub const NEUTRAL_ACP_CUBE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="m8 2 5 3v6l-5 3-5-3V5Zm-5 3 5 3 5-3M8 8v6" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/></svg>"#;

/// Resolves a runtime manifest id, product id, or known runtime alias to one of the
/// 47 official vendored ACP brand IDs (`runtimeBrandCatalog.ts`).
/// Returns `None` for `"peer"`, `"acp"`, `"custom-acp"`, or unknown custom IDs.
pub fn resolve_runtime_brand_id(raw: Option<&str>) -> Option<&'static str> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let hyphenated = lower.replace('_', "-");
    for candidate in [lower.as_str(), hyphenated.as_str()] {
        if matches!(candidate, "peer" | "custom-acp" | "acp") {
            return None;
        }
        if let Some((id, _)) = RUNTIME_BRAND_SVGS.iter().find(|(id, _)| *id == candidate) {
            return Some(id);
        }
        let alias = match candidate {
            "codex" | "codex-cli" => Some("codex-acp"),
            "claude-code" | "claude" => Some("claude-acp"),
            "cursor-agent" => Some("cursor"),
            "gemini-cli" => Some("gemini"),
            "kimi-cli" => Some("kimi-code"),
            "qwen-code-cli" => Some("qwen-code"),
            "oh-my-pi" => Some("omp"),
            "pi" => Some("pi-acp"),
            "copilot" | "github-copilot" => Some("github-copilot-cli"),
            "glm-acp" => Some("glm-acp-agent"),
            "grok" => Some("grok-build"),
            "antigravity" => Some("antigravity-acp"),
            "amp" => Some("amp-acp"),
            "factory" | "droid" => Some("factory-droid"),
            _ => None,
        };
        if let Some(target) = alias
            && let Some((id, _)) = RUNTIME_BRAND_SVGS.iter().find(|(id, _)| *id == target)
        {
            return Some(id);
        }
    }
    None
}

/// Returns the raw vendored SVG markup for an official runtime brand ID.
pub fn runtime_brand_svg(brand_id: &str) -> Option<&'static str> {
    if brand_id.eq_ignore_ascii_case("peer") {
        return Some(PEER_EXECUTOR_SVG);
    }
    let resolved = resolve_runtime_brand_id(Some(brand_id))?;
    RUNTIME_BRAND_SVGS
        .iter()
        .find(|(id, _)| *id == resolved)
        .map(|(_, svg_str)| *svg_str)
}

/// Official Paper/Obsidian brand ink (`runtimeBrandCatalog.ts:9-20`).
pub fn runtime_brand_ink_hex(brand_id: &str, dark: bool) -> &'static str {
    match (brand_id, dark) {
        ("claude-acp", false) => "#D97757",
        ("claude-acp", true) => "#E68A6B",
        ("gemini", false) => "#3B71E8",
        ("gemini", true) => "#7CA7FF",
        ("qwen-code", false) => "#5C47E5",
        ("qwen-code", true) => "#9A8CFF",
        ("glm-acp-agent", false) => "#2A5CE6",
        ("glm-acp-agent", true) => "#759BFF",
        ("minimax-code", false) => "#E13B5F",
        ("minimax-code", true) => "#F46D8A",
        ("amp-acp", false) => "#D9483B",
        ("amp-acp", true) => "#F2796E",
        ("kiro", false) => "#7C4DFF",
        ("kiro", true) => "#AE8CFF",
        (_, false) => "#18191B",
        (_, true) => "#ECEEF2",
    }
}

pub fn runtime_brand_ink_color(brand_id: &str, dark: bool) -> Hsla {
    let hex = match (brand_id, dark) {
        ("claude-acp", false) => 0xD97757,
        ("claude-acp", true) => 0xE68A6B,
        ("gemini", false) => 0x3B71E8,
        ("gemini", true) => 0x7CA7FF,
        ("qwen-code", false) => 0x5C47E5,
        ("qwen-code", true) => 0x9A8CFF,
        ("glm-acp-agent", false) => 0x2A5CE6,
        ("glm-acp-agent", true) => 0x759BFF,
        ("minimax-code", false) => 0xE13B5F,
        ("minimax-code", true) => 0xF46D8A,
        ("amp-acp", false) => 0xD9483B,
        ("amp-acp", true) => 0xF2796E,
        ("kiro", false) => 0x7C4DFF,
        ("kiro", true) => 0xAE8CFF,
        (_, false) => 0x18191B,
        (_, true) => 0xECEEF2,
    };
    nsh_core::color::rgb(hex).into()
}

/// Human-readable display label for an execution engine (`runtimeBrandCatalog.ts:53-75`).
pub fn runtime_brand_label(raw: &str) -> String {
    let Some(id) = resolve_runtime_brand_id(Some(raw)) else {
        if raw.eq_ignore_ascii_case("peer") || raw.trim().is_empty() {
            return "Peer Core".to_owned();
        }
        return "外部引擎".to_owned();
    };
    let known = match id {
        "claude-acp" => Some("Claude Code"),
        "codex-acp" => Some("Codex"),
        "cursor" => Some("Cursor"),
        "gemini" => Some("Gemini CLI"),
        "opencode" | "opencode-v2" => Some("OpenCode"),
        "github-copilot-cli" => Some("GitHub Copilot"),
        "glm-acp-agent" => Some("GLM"),
        "grok-build" => Some("Grok"),
        "kimi-code" | "kimi" => Some("Kimi"),
        "qwen-code" => Some("Qwen"),
        "minimax-code" => Some("MiniMax"),
        "pi-acp" => Some("Pi"),
        "omp" => Some("OMP"),
        "kiro" => Some("Kiro"),
        "cline" => Some("Cline"),
        "goose" => Some("Goose"),
        "kilo" => Some("Kilo"),
        "amp-acp" => Some("Amp"),
        "factory-droid" => Some("Factory"),
        "antigravity-acp" => Some("Antigravity"),
        _ => None,
    };
    if let Some(label) = known {
        return label.to_owned();
    }
    id.split('-')
        .filter(|part| *part != "acp")
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Renders an official external execution engine icon (`ExecutorIcon.tsx` 1:1).
pub fn executor_brand_icon(
    executor_kind: &str,
    manifest_id: Option<&str>,
    size_pt: f32,
    dark: bool,
) -> View {
    let brand_id = manifest_id
        .filter(|id| !id.eq_ignore_ascii_case("peer"))
        .and_then(|id| resolve_runtime_brand_id(Some(id)))
        .or_else(|| resolve_runtime_brand_id(Some(executor_kind)));

    let (raw_svg, color) = if let Some(id) = brand_id {
        let svg_str = runtime_brand_svg(id).unwrap_or(NEUTRAL_ACP_CUBE_SVG);
        (svg_str, runtime_brand_ink_color(id, dark))
    } else if executor_kind.eq_ignore_ascii_case("peer")
        && manifest_id.is_none_or(|id| id.eq_ignore_ascii_case("peer"))
    {
        (PEER_EXECUTOR_SVG, runtime_brand_ink_color("peer", dark))
    } else {
        (NEUTRAL_ACP_CUBE_SVG, runtime_brand_ink_color("acp", dark))
    };

    let raw_svg = if raw_svg == PEER_EXECUTOR_SVG {
        raw_svg.replace("#000000", "currentColor")
    } else {
        raw_svg.to_owned()
    };
    let colored = raw_svg.replace(
        "currentColor",
        brand_id
            .map(|id| runtime_brand_ink_hex(id, dark))
            .unwrap_or_else(|| runtime_brand_ink_hex("peer", dark)),
    );
    let src = ImageSrc::svg_markup(&colored);
    view()
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .child(svg(src).w(px(size_pt)).h(px(size_pt)).text_color(color))
}

// ─────────────────────────────────────────────────────────────────────────────
// Official LLM Model Provider Brand SVGs (1:1 with v0.1.0 LlmBrandIcon + llmBrand)
// ─────────────────────────────────────────────────────────────────────────────

/// Official vendored DeepSeek SVG mark (`assets/llm-providers/deepseek.svg`).
pub const DEEPSEEK_BRAND_SVG: &str = include_str!("../../assets/llm-providers/deepseek.svg");

/// Official vendored MiniMax SVG mark (`assets/llm-providers/minimax.svg`).
pub const MINIMAX_BRAND_SVG: &str = include_str!("../../assets/llm-providers/minimax.svg");

/// Clean vector mark for OpenRouter (multi-route branching glyph).
pub const OPENROUTER_BRAND_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="5" cy="12" r="2.2"/><circle cx="19" cy="6.5" r="2.2"/><circle cx="19" cy="17.5" r="2.2"/><path d="M7.2 11.2 16.8 7.3M7.2 12.8l9.6 3.9"/></svg>"#;

/// Clean vector mark for Volcengine / Ark (layered peak).
pub const VOLCENGINE_BRAND_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 19 10.5 6.5 14 13l2.2-3.5L20.5 19Z"/><path d="M8.8 12.5h4.2"/></svg>"#;

/// Clean vector mark for Meta / Llama (infinity loop).
pub const META_BRAND_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M6.8 16.5c-2.3 0-3.8-1.9-3.8-4.5s1.5-4.5 3.8-4.5c2.2 0 3.7 2.2 5.2 4.5 1.5 2.3 3 4.5 5.2 4.5 2.3 0 3.8-1.9 3.8-4.5s-1.5-4.5-3.8-4.5c-2.2 0-3.7 2.2-5.2 4.5-1.5 2.3-3 4.5-5.2 4.5Z"/></svg>"#;

/// Clean vector mark for Xiaomi MiMo (rounded M emblem).
pub const XIAOMI_BRAND_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="4.5" width="17" height="15" rx="4"/><path d="M7.5 15.5V9.5h4.2c1.2 0 1.8.6 1.8 1.8v4.2M10.5 15.5v-3.5M16.5 15.5v-6"/></svg>"#;

/// Fallback signal glyph for custom OpenAI/Anthropic compatible providers (`LlmBrandIcon.tsx`).
pub const CUSTOM_PROVIDER_SIGNAL_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4 12h4l2.2-4 3.6 8L16 12h4"/><circle cx="4" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="20" cy="12" r="1.4" fill="currentColor" stroke="none"/></svg>"#;

/// Canonical LLM provider brand identifiers (`v0.1.0:llmBrand.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LlmBrandId {
    OpenAi,
    Anthropic,
    Google,
    Xai,
    DeepSeek,
    Zhipu,
    Kimi,
    Moonshot,
    MiniMax,
    Volcengine,
    Xiaomi,
    Bailian,
    OpenCode,
    OpenRouter,
    Qwen,
    Meta,
    Mistral,
    Unknown,
}

fn contains_token_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn match_llm_brand(value: &str) -> Option<LlmBrandId> {
    if value.is_empty() {
        return None;
    }
    // Specific vendor / gateway brands MUST match before generic wire-protocol words
    // (`anthropic`, `openai`) so endpoints like `https://api.deepseek.com/anthropic`
    // or `https://opencode.ai/zen/go/v1` never get misclassified as Anthropic or OpenAI!
    if value.contains("opencode") || contains_token_word(value, "zen") {
        return Some(LlmBrandId::OpenCode);
    }
    if value.contains("deepseek") {
        return Some(LlmBrandId::DeepSeek);
    }
    if value.contains("zhipu")
        || value.contains("bigmodel")
        || value.contains("智谱")
        || value.contains("glm-coding-plan")
        || contains_token_word(value, "glm")
        || value.contains("z.ai")
    {
        return Some(LlmBrandId::Zhipu);
    }
    if value.contains("kimi-coding-plan") || contains_token_word(value, "kimi") {
        return Some(LlmBrandId::Kimi);
    }
    if value.contains("moonshot") || value.contains("月之暗面") {
        return Some(LlmBrandId::Moonshot);
    }
    if value.contains("minimax") || value.contains("minimaxi") {
        return Some(LlmBrandId::MiniMax);
    }
    if value.contains("volcengine")
        || value.contains("volces")
        || contains_token_word(value, "ark")
        || value.contains("火山")
        || value.contains("方舟")
        || value.contains("doubao")
        || value.contains("豆包")
    {
        return Some(LlmBrandId::Volcengine);
    }
    if value.contains("xiaomi")
        || value.contains("xiaomimimo")
        || contains_token_word(value, "mimo")
        || value.contains("小米")
    {
        return Some(LlmBrandId::Xiaomi);
    }
    if value.contains("bailian") || value.contains("dashscope") || value.contains("百炼") {
        return Some(LlmBrandId::Bailian);
    }
    if value.contains("qwen") || value.contains("tongyi") {
        return Some(LlmBrandId::Qwen);
    }
    if contains_token_word(value, "google")
        || contains_token_word(value, "gemini")
        || contains_token_word(value, "gemma")
        || contains_token_word(value, "vertex")
    {
        return Some(LlmBrandId::Google);
    }
    if contains_token_word(value, "xai") || contains_token_word(value, "grok") {
        return Some(LlmBrandId::Xai);
    }
    if contains_token_word(value, "meta") || value.contains("llama") {
        return Some(LlmBrandId::Meta);
    }
    if value.contains("mistral") || value.contains("mixtral") || value.contains("codestral") {
        return Some(LlmBrandId::Mistral);
    }
    if value.contains("openrouter") {
        return Some(LlmBrandId::OpenRouter);
    }
    if contains_token_word(value, "anthropic") || contains_token_word(value, "claude") {
        return Some(LlmBrandId::Anthropic);
    }
    if contains_token_word(value, "openai")
        || contains_token_word(value, "chatgpt")
        || contains_token_word(value, "codex")
        || contains_token_word(value, "gpt")
        || value.contains("gpt-")
        || contains_token_word(value, "o1")
        || contains_token_word(value, "o3")
        || contains_token_word(value, "o4")
    {
        return Some(LlmBrandId::OpenAi);
    }
    None
}

/// Resolves one visual brand for a provider channel or model row without remote assets.
pub fn resolve_llm_brand(
    channel_id: Option<&str>,
    provider_name: Option<&str>,
    service_template_id: Option<&str>,
    base_url: Option<&str>,
    model_id: Option<&str>,
) -> LlmBrandId {
    // Check fields in strict specificity order so an Anthropic-compatible or OpenAI-compatible
    // base URL path (e.g. `https://api.deepseek.com/anthropic`) never overrides the channel's own brand.
    for candidate in [
        model_id,
        service_template_id,
        channel_id,
        provider_name,
        base_url,
    ]
    .into_iter()
    .flatten()
    {
        let lowered = candidate.trim().to_ascii_lowercase();
        if lowered.is_empty() {
            continue;
        }
        if contains_token_word(&lowered, "compatible") || lowered.contains("兼容") {
            if let Some(hit) = match_llm_brand(&lowered)
                && hit != LlmBrandId::OpenAi
                && hit != LlmBrandId::Anthropic
            {
                return hit;
            }
            continue;
        }
        if let Some(hit) = match_llm_brand(&lowered) {
            return hit;
        }
    }
    LlmBrandId::Unknown
}

/// Human-readable brand label (`v0.1.0:llmBrand.ts`).
pub const fn llm_brand_label(brand: LlmBrandId) -> &'static str {
    match brand {
        LlmBrandId::OpenAi => "OpenAI",
        LlmBrandId::Anthropic => "Anthropic",
        LlmBrandId::Google => "Google Gemini",
        LlmBrandId::Xai => "xAI",
        LlmBrandId::DeepSeek => "DeepSeek",
        LlmBrandId::Zhipu => "智谱 GLM",
        LlmBrandId::Kimi => "Kimi",
        LlmBrandId::Moonshot => "Moonshot",
        LlmBrandId::MiniMax => "MiniMax",
        LlmBrandId::Volcengine => "Volcengine",
        LlmBrandId::Xiaomi => "Xiaomi MiMo",
        LlmBrandId::Bailian => "Aliyun Bailian",
        LlmBrandId::OpenCode => "OpenCode",
        LlmBrandId::OpenRouter => "OpenRouter",
        LlmBrandId::Qwen => "Qwen",
        LlmBrandId::Meta => "Meta",
        LlmBrandId::Mistral => "Mistral AI",
        LlmBrandId::Unknown => "自定义提供商",
    }
}

/// Official Paper/Obsidian brand tint for an LLM provider SVG mark.
pub fn llm_brand_ink_hex(brand: LlmBrandId, dark: bool) -> &'static str {
    match (brand, dark) {
        (LlmBrandId::DeepSeek, false) => "#4D6BFE",
        (LlmBrandId::DeepSeek, true) => "#7A94FF",
        (LlmBrandId::Anthropic, false) => "#D97757",
        (LlmBrandId::Anthropic, true) => "#E68A6B",
        (LlmBrandId::Google, false) => "#3B71E8",
        (LlmBrandId::Google, true) => "#7CA7FF",
        (LlmBrandId::Zhipu, false) => "#2A5CE6",
        (LlmBrandId::Zhipu, true) => "#759BFF",
        (LlmBrandId::MiniMax, false) => "#E13B5F",
        (LlmBrandId::MiniMax, true) => "#F46D8A",
        (LlmBrandId::Qwen | LlmBrandId::Bailian, false) => "#5C47E5",
        (LlmBrandId::Qwen | LlmBrandId::Bailian, true) => "#9A8CFF",
        (LlmBrandId::Mistral, false) => "#E06D1F",
        (LlmBrandId::Mistral, true) => "#F59852",
        (LlmBrandId::OpenRouter, false) => "#5E4AD4",
        (LlmBrandId::OpenRouter, true) => "#9B8BFF",
        (LlmBrandId::Volcengine, false) => "#2E6BE6",
        (LlmBrandId::Volcengine, true) => "#7AA8FF",
        (LlmBrandId::Xiaomi, false) => "#E66417",
        (LlmBrandId::Xiaomi, true) => "#F5914F",
        (LlmBrandId::Meta, false) => "#1D6CE0",
        (LlmBrandId::Meta, true) => "#6CA8FF",
        (_, false) => "#18191B",
        (_, true) => "#ECEEF2",
    }
}

fn llm_brand_ink_color(brand: LlmBrandId, dark: bool) -> Hsla {
    let hex = match (brand, dark) {
        (LlmBrandId::DeepSeek, false) => 0x4D6BFE,
        (LlmBrandId::DeepSeek, true) => 0x7A94FF,
        (LlmBrandId::Anthropic, false) => 0xD97757,
        (LlmBrandId::Anthropic, true) => 0xE68A6B,
        (LlmBrandId::Google, false) => 0x3B71E8,
        (LlmBrandId::Google, true) => 0x7CA7FF,
        (LlmBrandId::Zhipu, false) => 0x2A5CE6,
        (LlmBrandId::Zhipu, true) => 0x759BFF,
        (LlmBrandId::MiniMax, false) => 0xE13B5F,
        (LlmBrandId::MiniMax, true) => 0xF46D8A,
        (LlmBrandId::Qwen | LlmBrandId::Bailian, false) => 0x5C47E5,
        (LlmBrandId::Qwen | LlmBrandId::Bailian, true) => 0x9A8CFF,
        (LlmBrandId::Mistral, false) => 0xE06D1F,
        (LlmBrandId::Mistral, true) => 0xF59852,
        (LlmBrandId::OpenRouter, false) => 0x5E4AD4,
        (LlmBrandId::OpenRouter, true) => 0x9B8BFF,
        (LlmBrandId::Volcengine, false) => 0x2E6BE6,
        (LlmBrandId::Volcengine, true) => 0x7AA8FF,
        (LlmBrandId::Xiaomi, false) => 0xE66417,
        (LlmBrandId::Xiaomi, true) => 0xF5914F,
        (LlmBrandId::Meta, false) => 0x1D6CE0,
        (LlmBrandId::Meta, true) => 0x6CA8FF,
        (_, false) => 0x18191B,
        (_, true) => 0xECEEF2,
    };
    nsh_core::color::rgb(hex).into()
}

/// Returns the vendored official SVG markup for an LLM provider brand.
pub fn llm_brand_svg(brand: LlmBrandId) -> &'static str {
    match brand {
        LlmBrandId::OpenAi => runtime_brand_svg("codex-acp").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG),
        LlmBrandId::Anthropic => {
            runtime_brand_svg("claude-acp").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG)
        }
        LlmBrandId::Google => runtime_brand_svg("gemini").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG),
        LlmBrandId::Xai => runtime_brand_svg("grok-build").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG),
        LlmBrandId::DeepSeek => DEEPSEEK_BRAND_SVG,
        LlmBrandId::Zhipu => {
            runtime_brand_svg("glm-acp-agent").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG)
        }
        LlmBrandId::Kimi | LlmBrandId::Moonshot => {
            runtime_brand_svg("kimi").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG)
        }
        LlmBrandId::MiniMax => MINIMAX_BRAND_SVG,
        LlmBrandId::OpenCode => runtime_brand_svg("opencode").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG),
        LlmBrandId::Qwen | LlmBrandId::Bailian => {
            runtime_brand_svg("qwen-code").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG)
        }
        LlmBrandId::Mistral => {
            runtime_brand_svg("mistral-vibe").unwrap_or(CUSTOM_PROVIDER_SIGNAL_SVG)
        }
        LlmBrandId::OpenRouter => OPENROUTER_BRAND_SVG,
        LlmBrandId::Volcengine => VOLCENGINE_BRAND_SVG,
        LlmBrandId::Meta => META_BRAND_SVG,
        LlmBrandId::Xiaomi => XIAOMI_BRAND_SVG,
        LlmBrandId::Unknown => CUSTOM_PROVIDER_SIGNAL_SVG,
    }
}

/// Renders an official vector brand icon for a Model Provider channel or model row.
pub fn llm_provider_brand_icon(
    channel_id: Option<&str>,
    provider_name: Option<&str>,
    service_template_id: Option<&str>,
    base_url: Option<&str>,
    model_id: Option<&str>,
    size_pt: f32,
    dark: bool,
) -> View {
    let brand = resolve_llm_brand(
        channel_id,
        provider_name,
        service_template_id,
        base_url,
        model_id,
    );
    let raw_svg = llm_brand_svg(brand);
    let ink_hex = llm_brand_ink_hex(brand, dark);
    let colored = if brand == LlmBrandId::DeepSeek && dark {
        raw_svg.replace("#4D6BFE", ink_hex)
    } else {
        raw_svg.replace("currentColor", ink_hex)
    };
    let src = ImageSrc::svg_markup(&colored);
    let color = llm_brand_ink_color(brand, dark);
    view()
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .child(svg(src).w(px(size_pt)).h(px(size_pt)).text_color(color))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn spinner_uses_centered_quarter_arc_and_track_without_arrow() {
        let loader = peer_icon_svg(PeerIconName::Loader, "currentColor");
        assert!(loader.contains(r#"viewBox="0 0 24 24""#));
        assert!(loader.contains(r#"stroke-linecap="round""#));
        assert!(loader.contains(
            r#"<circle cx="12" cy="12" r="9" opacity=".22"/><path d="M12 3A9 9 0 0 1 21 12"/>"#
        ));
        assert_ne!(loader, peer_icon_svg(PeerIconName::Refresh, "currentColor"));
    }

    #[test]
    fn peer_icon_catalog_is_complete_and_every_svg_is_valid() {
        assert_eq!(PeerIconName::ALL.len(), 99);
        assert_eq!(PeerIconName::DISTINCT.len(), 98);

        for &name in PeerIconName::ALL {
            let markup = peer_icon_svg(name, "#1A1B1E");
            assert!(
                markup.starts_with("<svg "),
                "icon {:?} missing <svg root",
                name
            );
            assert!(
                markup.contains("viewBox="),
                "icon {:?} missing viewBox",
                name
            );
            assert!(
                markup.ends_with("</svg>"),
                "icon {:?} missing closing </svg>",
                name
            );
        }

        // Verify parity against apps/desktop/renderer/src/ui/icons/PeerIcon.tsx when present.
        let baseline = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../desktop/renderer/src/ui/icons/PeerIcon.tsx");
        if let Ok(source) = std::fs::read_to_string(&baseline) {
            let mut ts_names = Vec::new();
            for line in source.lines() {
                if let Some(rest) = line.trim().strip_prefix("| '")
                    && let Some(name) = rest.split('\'').next()
                {
                    ts_names.push(name.to_owned());
                }
            }
            let rust_names: Vec<&str> = PeerIconName::ALL.iter().map(|n| n.ts_name()).collect();
            assert_eq!(
                ts_names.len(),
                rust_names.len(),
                "PeerIconName count diverged from Electron PeerIcon.tsx"
            );
            for ts_name in &ts_names {
                assert!(
                    rust_names.contains(&ts_name.as_str()),
                    "missing PeerIconName variant for Electron icon '{ts_name}'"
                );
            }
        }
    }

    #[test]
    fn crafted_object_icons_render_all_eight_kinds_for_paper_and_obsidian() {
        assert_eq!(CraftedObjectKind::ALL.len(), 8);
        for &kind in CraftedObjectKind::ALL {
            for dark in [false, true] {
                let markup = crafted_object_svg(kind, dark);
                assert!(markup.starts_with("<svg "));
                assert!(markup.contains("viewBox=\"0 0 36 36\""));
                assert!(markup.ends_with("</svg>"));
            }
        }
    }

    #[test]
    fn vendored_runtime_icons_are_complete_and_byte_identical_to_baseline() {
        assert_eq!(RUNTIME_BRAND_SVGS.len(), 48);
        let omp = runtime_brand_svg("OMP").unwrap();
        assert_eq!(omp.matches("currentColor").count(), 3);
        assert_eq!(omp.matches("#f97316").count(), 3);
        for &(id, markup) in RUNTIME_BRAND_SVGS {
            assert!(markup.contains("<svg"), "{id} missing <svg");
            assert!(markup.contains("viewBox="), "{id} missing viewBox");
        }
        assert!(PEER_EXECUTOR_SVG.contains("<svg"));
        assert!(NEUTRAL_ACP_CUBE_SVG.contains("<svg"));

        // Verify byte-for-byte identity against read-only apps/desktop baseline when present.
        let local_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/runtime-icons");
        let baseline_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../desktop/renderer/src/assets/runtime-icons");
        if baseline_dir.is_dir() {
            let mut baseline_svgs: Vec<String> = std::fs::read_dir(&baseline_dir)
                .expect("read baseline dir")
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".svg"))
                .collect();
            baseline_svgs.sort();
            assert_eq!(baseline_svgs.len() + 1, RUNTIME_BRAND_SVGS.len());

            for file in &baseline_svgs {
                let expected = std::fs::read(baseline_dir.join(file)).expect("read baseline svg");
                let actual = std::fs::read(local_dir.join(file)).expect("read vendored svg");
                assert_eq!(
                    actual, expected,
                    "vendored runtime icon '{file}' drifted from baseline"
                );
            }
            let expected_sources =
                std::fs::read(baseline_dir.join("SOURCES.md")).expect("read baseline SOURCES.md");
            let actual_sources =
                std::fs::read(local_dir.join("SOURCES.md")).expect("read vendored SOURCES.md");
            assert_eq!(actual_sources, expected_sources);
        }
    }

    #[test]
    fn runtime_brand_resolution_maps_external_engines_and_excludes_peer() {
        assert_eq!(resolve_runtime_brand_id(Some("peer")), None);
        assert_eq!(resolve_runtime_brand_id(Some("acp")), None);
        assert_eq!(resolve_runtime_brand_id(Some("")), None);
        assert_eq!(resolve_runtime_brand_id(Some("codex")), Some("codex-acp"));
        assert_eq!(
            resolve_runtime_brand_id(Some("claude-code")),
            Some("claude-acp")
        );
        assert_eq!(
            resolve_runtime_brand_id(Some("claude_code")),
            Some("claude-acp")
        );
        assert_eq!(resolve_runtime_brand_id(Some("opencode")), Some("opencode"));
        assert_eq!(resolve_runtime_brand_id(Some("gemini-cli")), Some("gemini"));
        assert_eq!(resolve_runtime_brand_id(Some("cursor")), Some("cursor"));
    }

    #[test]
    fn llm_brand_resolution_and_svgs_cover_all_major_providers() {
        assert_eq!(
            resolve_llm_brand(
                Some("deepseek"),
                Some("DeepSeek"),
                Some("deepseek-api"),
                Some("https://api.deepseek.com/anthropic"),
                None
            ),
            LlmBrandId::DeepSeek
        );
        assert_eq!(
            resolve_llm_brand(
                Some("glm-coding-plan"),
                Some("GLM Coding Plan (国区)"),
                None,
                Some("https://open.bigmodel.cn/api/coding/paas/v4"),
                None
            ),
            LlmBrandId::Zhipu
        );
        assert_eq!(
            resolve_llm_brand(
                Some("opencode-go-openai"),
                Some("OpenCode Go"),
                Some("opencode-go"),
                None,
                None
            ),
            LlmBrandId::OpenCode
        );
        assert_eq!(
            resolve_llm_brand(Some("google"), Some("Google Gemini"), None, None, None),
            LlmBrandId::Google
        );
        assert_eq!(
            resolve_llm_brand(Some("openai"), Some("OpenAI"), None, None, None),
            LlmBrandId::OpenAi
        );
        assert_eq!(
            resolve_llm_brand(Some("anthropic"), Some("Anthropic"), None, None, None),
            LlmBrandId::Anthropic
        );
        assert_eq!(
            resolve_llm_brand(Some("minimax"), Some("MiniMax"), None, None, None),
            LlmBrandId::MiniMax
        );
        assert_eq!(
            resolve_llm_brand(Some("kimi"), Some("Kimi Coding Plan"), None, None, None),
            LlmBrandId::Kimi
        );
        assert_eq!(
            resolve_llm_brand(Some("xai"), Some("xAI Grok"), None, None, None),
            LlmBrandId::Xai
        );
        assert_eq!(
            resolve_llm_brand(Some("openrouter"), Some("OpenRouter"), None, None, None),
            LlmBrandId::OpenRouter
        );
        for brand in [
            LlmBrandId::OpenAi,
            LlmBrandId::Anthropic,
            LlmBrandId::Google,
            LlmBrandId::Xai,
            LlmBrandId::DeepSeek,
            LlmBrandId::Zhipu,
            LlmBrandId::Kimi,
            LlmBrandId::Moonshot,
            LlmBrandId::MiniMax,
            LlmBrandId::Volcengine,
            LlmBrandId::Xiaomi,
            LlmBrandId::Bailian,
            LlmBrandId::OpenCode,
            LlmBrandId::OpenRouter,
            LlmBrandId::Qwen,
            LlmBrandId::Meta,
            LlmBrandId::Mistral,
            LlmBrandId::Unknown,
        ] {
            let markup = llm_brand_svg(brand);
            assert!(markup.contains("<svg"), "{brand:?} missing <svg");
            assert!(markup.contains("viewBox="), "{brand:?} missing viewBox");
        }
    }
}
