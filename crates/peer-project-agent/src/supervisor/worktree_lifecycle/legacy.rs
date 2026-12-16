//! A migrated resource is not an executable session. This view is private
//! to cleanup and is never returned by the Worker scheduler or plan catalog.
use super::*;
use peer_store::matter::v10::{LegacyResource, MatterKernelV10};
fn blocked() -> ProjectError {
    ProjectError::code("worktree_cleanup_reconciliation_required")
}
impl SessionSupervisor {
    fn legacy_proof(&self, w: &str, session: &str) -> Result<LegacyResource, ProjectError> {
        let bot = self
            .profiles
            .read_strict(w)?
            .filter(|p| p.is_active() && p.workspace_id == w)
            .and_then(|p| p.registration_id)
            .ok_or_else(blocked)?;
        let p = MatterKernelV10::open_live(&self.data_home)
            .map_err(|_| blocked())?
            .legacy_cleanup_resource(w, &bot, session)
            .map_err(|_| blocked())?
            .ok_or_else(blocked)?;
        let stop = self
            .conversations
            .read_conversation_execution(&p.worker)?
            .ok_or_else(blocked)?;
        if !stop.valid()
            || !stop.permits_new_run()
            || stop.unknown_usage
            || stop.stop.is_none()
            || !stop.pending_tools.is_empty()
            || !stop.handles.is_empty()
            || stop.engine != "peer-native"
            || stop.attribution["runtimeKind"] != "peer"
            || stop.attribution["runId"] != p.plan
            || stop.attribution["attemptId"] != p.native_attempt
            || sha256_json(&json!(stop.stop)) != p.stop_digest
        {
            return Err(blocked());
        }
        let tree = Path::new(&p.tree);
        if tree.try_exists().map_err(|_| blocked())?
            && (p.cleaned
                || p.prior
                || p.directory_identity.is_none()
                || peer_store::matter::matter_directory_identity(tree) != p.directory_identity)
        {
            return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
        }
        Ok(p)
    }
    pub(crate) fn legacy_cleanup_projection(
        &self,
        w: &str,
        session: &str,
    ) -> Result<Value, ProjectError> {
        let p = self.legacy_proof(w, session)?;
        let status = p.terminal_status.as_str();
        let mut plan = json!({"legacyInterrupted":p.interrupted,"legacyResourceDigest":sha256_json(&json!(p)),"planId":p.plan,"status":status,
          "originWorkspacePath":p.origin,"targetWorkspacePath":p.tree,
          "runner":{"status":status},"delegationOrigin":{"workspaceId":w,"matterId":p.matter,"matterBriefRevision":p.brief_revision,"sessionId":session,"attemptNo":p.attempt,"followUpEpoch":p.epoch,"phase":status,
          "workerConversationId":p.worker,"executionGeneration":p.generation,"runtimeAdmission":{"generation":p.generation,"epoch":p.epoch,
          "identity":{"runRuntimeKind":"peer","runId":p.plan,"attemptId":p.native_attempt}}},
          "deliveryBinding":{"repoKey":p.repo_key,"repoRoot":p.repo,"targetWorkspacePath":p.repo,"repoCommonDir":p.common,"branch":p.branch,"taskBranch":p.branch,
          "baselineCommit":p.base,"baseSha":p.base,"targetBranch":p.target,"requestedIsolation":"worktree"},
          "legacyDirectoryIdentity":p.directory_identity});
        let b = &mut plan["deliveryBinding"];
        if p.prior {
            b["priorWorktreePath"] = json!(p.tree)
        } else {
            b["executionRoot"] = json!(p.tree);
            b["worktreePath"] = json!(p.tree);
            b["executionIsolation"] = json!("worktree");
            b["effectiveIsolation"] = json!("worktree");
        }
        if p.cleaned {
            plan["worktreeCleanup"] =
                json!({"status":"cleaned","discarded":true,"taskHead":p.cleaned_tip});
        }
        if p.scope_failure {
            plan["failure"] = json!({"code":"write_scope_changed"});
            plan["runner"]["blockedReason"] = json!("execution_outcome_unknown");
            plan["delegationOrigin"]["runtimeOutcome"] = json!("unknown");
        }
        self.load_worktree_state(&mut plan)?;
        if plan["worktreeCleanup"]["status"] == "cleaned"
            && plan["worktreeWriteRecovery"]["disposition"] == "discard"
            && plan["worktreeWriteRecovery"]["priorExecutionGeneration"] == p.generation
        {
            plan["legacyInterrupted"] = json!(false);
            plan["runner"]["blockedReason"] = Value::Null;
            plan["delegationOrigin"]["runtimeOutcome"] = Value::Null;
        }
        Ok(plan)
    }
    pub(super) fn recheck_legacy_cleanup(&self, plan: &Value) -> Result<(), ProjectError> {
        if let Some(expected) = plan["legacyResourceDigest"].as_str() {
            let o = &plan["delegationOrigin"];
            let p = self.legacy_proof(
                o["workspaceId"].as_str().ok_or_else(blocked)?,
                o["sessionId"].as_str().ok_or_else(blocked)?,
            )?;
            if sha256_json(&json!(p)) != expected
                || self.has_live_host_execution(plan)
                || self.has_unsettled_conversation_write(plan)?
            {
                return Err(blocked());
            }
        }
        Ok(())
    }
}
