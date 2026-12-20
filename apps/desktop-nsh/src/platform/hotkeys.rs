//! Global Computer Use emergency stop hotkey controller powered by
//! `DesktopCommand::RegisterGlobalShortcut` (macOS Carbon `RegisterEventHotKey`
//! with ZERO Accessibility permission prompt, Win32 `RegisterHotKey`, Linux portal)
//! and wired directly to the high-priority `PeerRpcClient::call_control` lane.

#![forbid(unsafe_code)]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use nsh_core::{
    desktop::Shortcut,
    element::desktop::{
        register_global_shortcut, unregister_all_global_shortcuts, unregister_global_shortcut,
    },
    platform::Os,
};
use serde_json::json;

use crate::rpc::PeerRpcClient;

/// Default cross-platform accelerator string stored in Settings -> Security.
pub const DEFAULT_EMERGENCY_STOP_SETTING: &str = "CmdOrCtrl+Shift+.";

/// Returns the platform-canonical NSH keystroke string for the emergency stop hotkey:
/// - macOS: `"cmd+shift+."` (Carbon `RegisterEventHotKey`, zero Accessibility prompt)
/// - Windows / Linux: `"ctrl+shift+."`
pub const fn default_emergency_stop_accelerator(os: Os) -> &'static str {
    match os {
        Os::MacOs => "cmd+shift+.",
        _ => "ctrl+shift+.",
    }
}

/// Normalizes Electron / UI display accelerators (`CmdOrCtrl+Shift+.`, `CommandOrControl+Shift+.`,
/// `⌘⇧.`, `Ctrl+Shift+.`) into a validated NSH [`Shortcut`] keystroke string.
pub fn normalize_nsh_accelerator(raw: &str, is_mac: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("accelerator is empty".to_owned());
    }

    // Handle compact macOS glyph form like `⌘⇧.` or `⌃⌥⇧⌘K`.
    let expanded = if !trimmed.contains('+')
        && (trimmed.contains('⌘')
            || trimmed.contains('⇧')
            || trimmed.contains('⌥')
            || trimmed.contains('⌃'))
    {
        let mut parts: Vec<String> = Vec::new();
        let mut remainder = String::new();
        for ch in trimmed.chars() {
            match ch {
                '⌘' => parts.push("cmd".to_owned()),
                '⇧' => parts.push("shift".to_owned()),
                '⌥' => parts.push("alt".to_owned()),
                '⌃' => parts.push("ctrl".to_owned()),
                other if !other.is_whitespace() => remainder.push(other),
                _ => {}
            }
        }
        if !remainder.is_empty() {
            parts.push(remainder.to_ascii_lowercase());
        }
        parts.join("+")
    } else {
        let mut parts: Vec<String> = Vec::new();
        for token in trimmed.split('+') {
            let t = token.trim().to_ascii_lowercase();
            if t.is_empty() {
                continue;
            }
            let mapped = match t.as_str() {
                "cmdorctrl" | "commandorcontrol" | "mod" => {
                    if is_mac {
                        "cmd"
                    } else {
                        "ctrl"
                    }
                }
                "command" | "meta" | "super" | "win" => "cmd",
                "control" => "ctrl",
                "option" | "opt" => "alt",
                other => other,
            };
            parts.push(mapped.to_owned());
        }
        parts.join("+")
    };

    if expanded.is_empty() {
        return Err(format!("invalid accelerator: {raw:?}"));
    }

    Shortcut::parse(&expanded, is_mac)
        .map_err(|err| err.to_string())
        .map(|_| expanded)
}

#[derive(Debug, Clone, Default)]
struct HotkeyInnerState {
    registered_keystroke: Option<String>,
    last_status_message: Option<String>,
    registration_count: usize,
    unregistration_count: usize,
}

/// Manages lifecycle of the global Computer Use emergency stop hotkey:
/// - Only registered while `computer_use_enabled || active_controlled_tasks > 0`.
/// - Cleanly unregistered when disabled, changed, or on application exit.
/// - Triggering invokes the high-priority `PeerRpcClient::call_control` emergency stop lane.
#[derive(Clone, Default)]
pub struct EmergencyStopHotkeyController {
    active: Arc<AtomicBool>,
    trigger_count: Arc<AtomicUsize>,
    state: Arc<Mutex<HotkeyInnerState>>,
}

impl EmergencyStopHotkeyController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the global emergency stop hotkey is currently registered with the OS.
    pub fn is_registered(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Currently registered NSH accelerator string, if active.
    pub fn registered_accelerator(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.registered_keystroke.clone())
    }

    /// Number of times the emergency stop hotkey has been triggered.
    pub fn trigger_count(&self) -> usize {
        self.trigger_count.load(Ordering::SeqCst)
    }

    /// Registration & unregistration lifecycle counters for deterministic assertions.
    pub fn lifecycle_counts(&self) -> (usize, usize) {
        self.state
            .lock()
            .map(|s| (s.registration_count, s.unregistration_count))
            .unwrap_or((0, 0))
    }

    /// Last user-visible emergency stop status banner text.
    pub fn last_status_message(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.last_status_message.clone())
    }

    /// Synchronizes global hotkey registration against current Computer Use policy & active tasks.
    ///
    /// Calls real `nsh_core::element::desktop::{register_global_shortcut, unregister_global_shortcut}`
    /// whenever `use_nsh_runtime == true`.
    pub fn sync_registration<F>(
        &self,
        os: Os,
        computer_use_enabled: bool,
        active_controlled_tasks: usize,
        configured_accelerator: &str,
        use_nsh_runtime: bool,
        on_trigger: F,
    ) -> Result<bool, String>
    where
        F: Fn() + 'static,
    {
        let should_register = computer_use_enabled || active_controlled_tasks > 0;
        let is_mac = os == Os::MacOs;

        if !should_register {
            self.unregister(use_nsh_runtime);
            return Ok(false);
        }

        let normalized = normalize_nsh_accelerator(configured_accelerator, is_mac)
            .unwrap_or_else(|_| default_emergency_stop_accelerator(os).to_owned());

        let already_same = self
            .state
            .lock()
            .ok()
            .is_some_and(|s| s.registered_keystroke.as_deref() == Some(normalized.as_str()));
        if already_same && self.is_registered() {
            return Ok(true);
        }

        // Unregister previous keystroke cleanly before re-registering.
        if self.is_registered() {
            self.unregister(use_nsh_runtime);
        }

        if use_nsh_runtime {
            let trigger_counter = Arc::clone(&self.trigger_count);
            let state_ref = Arc::clone(&self.state);
            let _answer = register_global_shortcut(&normalized, move || {
                trigger_counter.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut st) = state_ref.lock() {
                    st.last_status_message = Some(
                        "已通过全局急停热键切断 Computer Use 控制并发送高优先级停止指令。"
                            .to_owned(),
                    );
                }
                on_trigger();
            });
        }

        self.active.store(true, Ordering::SeqCst);
        if let Ok(mut st) = self.state.lock() {
            st.registered_keystroke = Some(normalized);
            st.registration_count = st.registration_count.saturating_add(1);
        }
        Ok(true)
    }

    pub(crate) fn confirm_registration(&self, accelerator: String) {
        self.active.store(true, Ordering::SeqCst);
        if let Ok(mut s) = self.state.lock() {
            s.registered_keystroke = Some(accelerator);
            s.registration_count += 1;
        }
    }
    /// Unregisters the currently active global hotkey (safe to call repeatedly).
    pub fn unregister(&self, use_nsh_runtime: bool) {
        let prev = self
            .state
            .lock()
            .ok()
            .and_then(|mut s| s.registered_keystroke.take());
        if let Some(keystroke) = prev {
            if use_nsh_runtime {
                unregister_global_shortcut(&keystroke);
            }
            if let Ok(mut st) = self.state.lock() {
                st.unregistration_count = st.unregistration_count.saturating_add(1);
            }
        }
        self.active.store(false, Ordering::SeqCst);
    }

    /// Teardown hook called on app quit.
    pub fn unregister_all(&self, use_nsh_runtime: bool) {
        self.unregister(use_nsh_runtime);
        if use_nsh_runtime {
            unregister_all_global_shortcuts();
        }
    }

    /// Simulates a hotkey trigger in headless/unit tests, recording status & invoking `on_trigger`.
    pub fn simulate_trigger(&self, on_trigger: impl FnOnce()) {
        self.trigger_count.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut st) = self.state.lock() {
            st.last_status_message =
                Some("已通过全局急停热键切断 Computer Use 控制并发送高优先级停止指令。".to_owned());
        }
        on_trigger();
    }
}

/// Dispatches the Computer Use emergency stop command directly on the high-priority
/// `PeerRpcClient::call_control` lane so bulk traffic can never delay stopping desktop input.
pub async fn send_emergency_stop_control(
    rpc: &PeerRpcClient,
) -> Result<serde_json::Value, peer_core_rpc::LocalCoreError> {
    rpc.call_control("computerUse.emergencyStop", json!({ "version": 1 }))
        .await
}
