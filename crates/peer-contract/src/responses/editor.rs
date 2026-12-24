use super::*;
use crate::params::{EditHandle, EditWriter, Observation};

records! {
    PreviewResult {ok:bool,status:String} [token:String,path:String,source:String,can_request_single_file_preview:bool,challenge:String]
    PreviewChallenge {} [id:String,token:String,path:String,source:String]
    GitDiffResult {ok:bool,status:String} [diff_text:String,error:String,resolved_path:String,resolved_from:String,from_ref:String,to_ref:String,workspace_root:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] untracked:Vec<String>,untracked_truncated:bool]
    GitOverview {ok:bool} [code:String,mode:String,repos:Vec<GitRepo>,default_bases:BTreeMap<String,String>]
    GitRepo {} [repo_key:String,name:String,repo_root:String,branch:String,head_short:String,upstream:String,default_ref:String,compare_ref:String,ahead:u64,behind:u64,detached:bool,unborn:bool,clean:bool,changed_count:u64,staged_count:u64,unstaged_count:u64,untracked_count:u64,observed_at:String,status:GitStatus]
    GitStatus {kind:String,is_git_repo:bool,observed_at:String} [repo_root:String,branch:String,head_short:String,detached:bool,unborn:bool,clean:bool,filters_disabled:bool,changed_count:u64,staged_count:u64,unstaged_count:u64,untracked_count:u64,entries:Vec<GitEntry>,truncated:bool,total_entries:u64]
    GitEntry {path:String} [index:String,worktree:String,conflicted:bool,open_path:String]
    BranchList {ok:bool} [code:String,current:String,default_ref:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] local_branches:Vec<Branch>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] remote_branches:Vec<Branch>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] candidates:Vec<Branch>]
    Branch {name:String} [kind:String,committer_date:TimeStamp]
    DefaultBase {ok:bool} [base_ref:String,code:String]
    PageContent {ok:bool} [record:crate::pages::PageRecord,version:crate::pages::PageVersion,matter_ref:crate::pages::MatterRef,content:String,code:String]
    PageHistory {ok:bool} [items:Vec<crate::pages::PageVersion>,next_cursor:String,snapshot_revision:String,code:String]
    EditOpen {ok:bool} [code:String,handle:EditHandle,draft:TextDraft]
    EditAcquired {ok:bool} [code:String,handle:EditHandle,draft:TextDraft,writer:EditWriter]
    EditClosed {ok:bool} [code:String]
    EditDiscarded {ok:bool} [code:String]
    EditSaved {ok:bool} [code:String,saved:SavedDraft]
    SavedDraft {draft_id:String,revision:u64,updated_at:String,text_version:String} []
    EditSubmitted {ok:bool} [code:String,operation:EditOperation,live:bool,host_owned_here:bool,has_actual_result:bool,governance:EditGovernance,permission:EditPermission,permission_elsewhere:bool]
    EditGovernance {} [permission:EditPermission,permission_elsewhere:bool,evidence_ref:String]
    EditPermission {} [id:String,reason:String,capability_id:String,tool_call_id:String,deadline_at:String]
    EditList {ok:bool} [code:String,drafts:Vec<TextDraft>,operations:Vec<EditOperation>,next_cursor:String,stale_count:u64]
    TextDraft {id:String,revision:u64} [created_at:String,updated_at:String,base_text:String,text:String,has_changes:bool,target:EditTarget]
    EditTarget {recipient:EditRecipient,reference:DocumentReference,base:Observation} []
    EditRecipient {workspace_id:String,conversation_id:String} []
    DocumentReference {workspace_id:String,path:String,kind:String,expected_observation:Observation} [relative_to:String,task:DocumentTask]
    DocumentTask {session_id:String,plan_id:String} []
    EditOperation {draft_id:String,draft_revision:u64,target:EditTarget,provider_id:String,proposed_version:String,request_id:String,payload_hash:String,phase:String,created_at:String,updated_at:String} [host_epoch:String,receipt:EditOutcome]
    EditOutcome {outcome:String} [tool_call_id:String,evidence_ref:String,observed_version:String]
    InteractiveRead {ok:bool} [state:InteractiveState,code:String]
    InteractiveState {} [revision:u64,content_version:String,updated_at:String,fields:BTreeMap<String,InputField>]
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InputField {
    Text(String),
    Number(Number),
    Flag(bool),
    Selection(Vec<String>),
    Other(crate::responses::WorkerSegmentArg),
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(
            serde_json::from_str::<InputField>(raw).is_ok(),
            "InputField {raw}"
        );
    }
}
