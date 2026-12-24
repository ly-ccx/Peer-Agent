pub use peer_contract::vault::*;
use serde::Deserialize;
/// Private input for a local, one-time browser upload decision. Never persisted.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserUploadApprovalSelection {
    #[serde(default)]
    pub selected_upload_path: Option<std::path::PathBuf>,
}
