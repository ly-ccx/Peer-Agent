//! Navigation and unsaved inputs belong to the open Settings window. Domain
//! snapshots can invalidate a section without choosing another object for it.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct EngineDraft {
    pub selected_id: Signal<String>,
    pub detail_tab: Signal<usize>,
    pub catalog_tab: Signal<usize>,
    pub catalog_search: Signal<String>,
    pub wizard_open: Signal<bool>,
    pub editor: Signal<Option<serde_json::Value>>,
    pub custom_name: Signal<String>,
    pub custom_cmd: Signal<String>,
    pub config_dir: Signal<String>,
    pub args: Signal<String>,
    pub expanded: Signal<Option<String>>,
}
impl EngineDraft {
    pub fn new() -> Self {
        Self {
            selected_id: signal(String::new()),
            detail_tab: signal(0),
            catalog_tab: signal(0),
            catalog_search: signal(String::new()),
            wizard_open: signal(false),
            editor: signal(None),
            custom_name: signal(String::new()),
            custom_cmd: signal(String::new()),
            config_dir: signal(String::new()),
            args: signal(String::new()),
            expanded: signal(None),
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct ChannelDraft {
    pub original: Signal<Option<crate::state_wave4::edits::ProviderBaseline>>,
    pub selected_group_id: Signal<String>,
    pub editing_name: Signal<String>,
    pub editing_url: Signal<String>,
    pub editing_key: Signal<String>,
    pub new_model_draft: Signal<String>,
    pub budget_draft: Signal<String>,
    pub adding: Signal<Option<LlmProviderRecord>>,
}
impl ChannelDraft {
    pub fn new() -> Self {
        Self {
            original: signal(None),
            selected_group_id: signal(String::new()),
            editing_name: signal(String::new()),
            editing_url: signal(String::new()),
            editing_key: signal(String::new()),
            new_model_draft: signal(String::new()),
            budget_draft: signal(String::new()),
            adding: signal(None),
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct OtherDraft {
    pub relay_enabled: Signal<bool>,
    pub relay: Signal<String>,
    pub recording: Signal<bool>,
}
