use super::PageService;
use crate::{CoordinationHub, sha256_json};
use peer_protocol::{ExecutionResourceScope, pages::PageUpdated};
use peer_runtime::{
    CancellationToken,
    capability::{CapabilityError, ProviderPermission},
    providers::{
        CapabilityProvider, EffectAdmission, EffectFuture, EffectOutcome, PreparedEffect,
        ProviderCall,
    },
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const CAPABILITIES: [&str; 4] = [
    "local.page.create",
    "local.page.update",
    "local.page.read",
    "local.page.list",
];

pub type PageChangedListener = Arc<dyn Fn(PageUpdated) + Send + Sync>;

pub(crate) struct PageTools {
    pub home: PathBuf,
    pub workspace: String,
    pub epoch: Option<String>,
    pub coordination: Arc<CoordinationHub>,
    pub listener: Option<PageChangedListener>,
    pub remote: bool,
    pub update_target: Option<(String, u64)>,
}

impl CapabilityProvider for PageTools {
    fn manifests(&self) -> Vec<(String, Value)> {
        let text = json!({"type":"string"});
        let format = json!({"enum":["markdown","html_canvas"]});
        let revision = json!({"type":"integer","minimum":1});
        let definitions = [
            (
                "create_page",
                "Create a document owned by the current Bot.",
                json!({"title":text,"content":text,"format":format}),
                &["title", "content", "format"][..],
            ),
            (
                "update_page",
                "Update a current Bot document using the exact expected revision, or restore a retained revision as a new one.",
                json!({"pageId":text,"expectedRevision":revision,"restoreRevision":revision,"patch":{"type":"object","additionalProperties":false,"properties":{"title":text,"content":text,"format":format}}}),
                &["pageId", "expectedRevision"],
            ),
            (
                "read_page",
                "Read an authorized document revision or the current Matter reference.",
                json!({"pageId":text,"revision":revision}),
                &["pageId"],
            ),
            (
                "list_pages",
                "List the current Bot's authorized documents and Matter dossiers.",
                json!({"kind":{"enum":["document","matter_dossier"]},"query":text,"cursor":text,"limit":{"type":"integer","minimum":1,"maximum":100}}),
                &[],
            ),
        ];
        definitions.into_iter().zip(CAPABILITIES).enumerate()
            .filter(|(index, _)| !self.remote || *index >= 2)
            .map(|(index, ((name, description, properties, required), capability))| {
                (name.to_owned(), json!({"capabilityId":capability,"displayName":name,"description":description,"sideEffectLevel":if index < 2 {"L2"} else {"L1"},"modeScopes":["project_agent"],"inputSchema":{"type":"object","additionalProperties":false,"properties":properties,"required":required}}))
            }).collect()
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        _workspace: &Path,
        _home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        let (method, write) = match capability {
            "local.page.create" if !self.remote => ("create", true),
            "local.page.update" if !self.remote => ("update", true),
            "local.page.read" => ("get", false),
            "local.page.list" => ("list", false),
            _ => return Err(CapabilityError("tool_not_projected")),
        };
        if method == "update" {
            let id = args["pageId"]
                .as_str()
                .ok_or(CapabilityError("INVALID_INPUT"))?;
            let revision = args["expectedRevision"]
                .as_u64()
                .ok_or(CapabilityError("INVALID_INPUT"))?;
            if let Some((target, expected_revision)) = &self.update_target
                && (target != id || *expected_revision != revision)
            {
                return Err(CapabilityError("ROUTINE_PAGE_SCOPE_CHANGED"));
            }
            PageService::new(&self.home, Some(&self.workspace))
                .check_update_scope(id, revision)
                .map_err(|error| match error {
                    super::PageRejection::Store(
                        peer_store::pages::PageError::RevisionConflict(_),
                    ) => CapabilityError("REVISION_CONFLICT"),
                    super::PageRejection::Store(peer_store::pages::PageError::Archived) => {
                        CapabilityError("PAGE_ARCHIVED")
                    }
                    _ => CapabilityError("NOT_FOUND"),
                })?;
        }
        Ok(Box::new(PageTool {
            home: self.home.clone(),
            workspace: self.workspace.clone(),
            epoch: self.epoch.clone(),
            coordination: Arc::clone(&self.coordination),
            listener: self.listener.clone(),
            method,
            write,
            args,
            admission: None,
        }))
    }
}

struct PageTool {
    home: PathBuf,
    workspace: String,
    epoch: Option<String>,
    coordination: Arc<CoordinationHub>,
    listener: Option<PageChangedListener>,
    method: &'static str,
    write: bool,
    args: Value,
    admission: Option<EffectAdmission>,
}

impl PreparedEffect for PageTool {
    fn admission(&mut self, port: EffectAdmission) {
        self.admission = Some(port);
    }
    fn permission(&self) -> ProviderPermission {
        if self.write {
            ProviderPermission::ProjectControl
        } else {
            ProviderPermission::Read
        }
    }

    fn args(&self) -> &Value {
        &self.args
    }

    fn requires_scoped_approval(&self) -> bool {
        self.method == "update"
    }

    fn write_scope_facts(&self) -> Option<Value> {
        (self.method == "update").then(|| json!({"kind":"page_id","pageId":self.args["pageId"],"expectedRevision":self.args["expectedRevision"]}))
    }

    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, CapabilityError> {
        Ok(Vec::new())
    }

    fn start(
        mut self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, CapabilityError> {
        let admission = self
            .admission
            .take()
            .ok_or(CapabilityError("execution_admission_closed"))?;
        if self.write {
            self.args["operationId"] =
                json!(sha256_json(&json!([self.workspace, call.tool_call_id()])));
        }
        Ok(Box::pin(async move {
            if let Err(error) = admission.check().await {
                return EffectOutcome::not_dispatched(error.0);
            }
            if cancel.is_cancelled() {
                return EffectOutcome::not_dispatched("CANCELLED");
            }
            if self
                .epoch
                .as_deref()
                .is_none_or(|epoch| !self.coordination.holds_generation(&self.workspace, epoch))
            {
                return EffectOutcome::not_dispatched("LEASE_REQUIRED");
            }
            let service = PageService::new(&self.home, Some(&self.workspace));
            let (output, error) = match service.request(self.method, self.args) {
                Ok((output, event)) => {
                    if let Some((listener, event)) = self.listener.zip(event) {
                        listener(event);
                    }
                    (output, None)
                }
                Err(rejected) => (rejected.value(), Some("PAGE_REQUEST_REJECTED")),
            };
            EffectOutcome {
                status: if error.is_some() { "failed" } else { "success" },
                output,
                error,
                artifacts: Vec::new(),
                ended: true,
                materialization: None,
                input_diagnostic: None,
                not_dispatched: false,
            }
        }))
    }
}
