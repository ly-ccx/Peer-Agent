use super::{Result, VNextError as Error, context::Context};
use crate::{matter::contract::ExecutionContract, supervisor::gate};
use peer_protocol::projection::*;
use peer_runtime::manifest::ManifestCatalog;
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Engine {
    PeerCore,
    Codex,
    ClaudeCode,
    AcpOpenCode,
    AcpGemini,
}
#[derive(Debug)]
pub struct Session {
    pub engine_id: Engine,
    pub manifest_id: String,
    pub manifest_version: u32,
    pub isolation_mode: &'static str,
    pub native_session_id: String,
}
impl Engine {
    fn manifest(self) -> &'static str {
        match self {
            Self::PeerCore => "peer",
            Self::Codex => "codex",
            Self::ClaudeCode => "claude_code",
            Self::AcpOpenCode => "opencode",
            Self::AcpGemini => "gemini_cli",
        }
    }
    pub fn terminal(self) -> &'static str {
        match self {
            Self::PeerCore | Self::Codex => "completed",
            Self::ClaudeCode => "success",
            Self::AcpOpenCode | Self::AcpGemini => "end_turn",
        }
    }
    fn fresh(self) -> Result<Session> {
        let m = ManifestCatalog::get(self.manifest()).ok_or(Error::InfraUnavailable)?;
        Ok(Session {
            engine_id: self,
            manifest_id: m.id.clone(),
            manifest_version: m.manifest_version,
            isolation_mode: if self == Self::PeerCore {
                "isolated_context"
            } else {
                "one_shot"
            },
            native_session_id: Uuid::new_v4().to_string(),
        })
    }
}
/// Only a sealed protocol stream can produce a candidate. No transcript sink or resume handle.
pub trait VNextOrchestrationEngine {
    fn start_new(&mut self, session: &Session, system: &str, facts: &[String]) -> Result<Stream>;
}
pub struct Stream {
    pub session_id: String,
    pub staged_report: Option<String>,
    pub terminal: Option<String>,
    pub error: bool,
    pub exit_code: Option<i32>,
}
pub struct Candidate {
    pub session: Session,
    report: String,
}
pub fn execute(
    engine: Engine,
    adapter: &mut impl VNextOrchestrationEngine,
    c: &Context,
) -> Result<Candidate> {
    if c.identity.runtime_identity != engine.manifest() {
        return Err(Error::Conflict);
    }
    let session = engine.fresh()?;
    let s = adapter.start_new(&session, &c.system_context, &c.untrusted_facts)?;
    if s.session_id != session.native_session_id
        || s.error
        || s.exit_code != Some(0)
        || s.terminal.as_deref() != Some(engine.terminal())
    {
        return Err(Error::EffectUnknown);
    }
    Ok(Candidate {
        session,
        report: s.staged_report.ok_or(Error::SourceMissing)?,
    })
}
#[derive(Clone, Copy)]
pub struct Delivery {
    pub contract: DeliveryContract,
    pub read_only: bool,
    pub worktree: bool,
}
/// Host inspection result, never supplied by the model.
pub enum Checkout<'a> {
    Managed(&'a Value),
    Unchanged,
    Changed,
}
impl Candidate {
    pub fn verify(
        &self,
        d: Delivery,
        checkout: Checkout<'_>,
        review: impl FnOnce(&str) -> ReviewState,
    ) -> ProjectionVerification {
        let head = match checkout {
            Checkout::Managed(binding) => crate::worktree::candidate_gate_head(binding),
            Checkout::Unchanged => Err(peer_protocol::verification::worktree_gate::NO_CODE_CHANGES),
            Checkout::Changed => Err(peer_protocol::verification::worktree_gate::DIRTY_WORKTREE),
        };
        self.inspect(d, head, review)
    }
    pub(super) fn inspect(
        &self,
        d: Delivery,
        head: std::result::Result<String, &'static str>,
        review: impl FnOnce(&str) -> ReviewState,
    ) -> ProjectionVerification {
        let stub = gate::error_envelope(&self.report);
        let admission = || {
            let mut c = ExecutionContract::root(
                d.read_only,
                if d.worktree { "worktree" } else { "none" },
                "vnext",
            )
            .map_err(|_| "invalid_contract")?;
            c.delivery_contract = Some(d.contract);
            c.validate_delivery(d.worktree)
                .map_err(|_| "delivery_requires_authorized_worktree")?;
            if stub || self.report.trim().is_empty() {
                return Err("invalid_report");
            }
            let effective_head = if d.worktree {
                head
            } else {
                Err(peer_protocol::verification::worktree_gate::NO_CODE_CHANGES)
            };
            gate::delivery_gate(
                d.contract,
                d.read_only,
                &gate::report_manifest(&self.report)?,
                effective_head,
            )
        };
        if let Err(code) = admission() {
            return ProjectionVerification {
                status: ProjectionStatus::Blocked,
                delivery_validity: if stub {
                    ProjectionValidity::ErrorStubRejected
                } else if self.report.trim().is_empty() {
                    ProjectionValidity::Missing
                } else {
                    ProjectionValidity::Incomplete
                },
                l1: GateState::Blocked,
                l2: None,
                reason_codes: vec![code.into()],
            };
        }
        let l2 = review(&self.report);
        ProjectionVerification {
            status: match l2 {
                ReviewState::Passed => ProjectionStatus::Passed,
                ReviewState::Rejected => ProjectionStatus::Rejected,
                ReviewState::InfraUnavailable => ProjectionStatus::InfraUnavailable,
                ReviewState::Skipped => ProjectionStatus::Skipped,
            },
            delivery_validity: ProjectionValidity::Valid,
            l1: GateState::Passed,
            l2: Some(l2),
            reason_codes: vec![],
        }
    }
}

/// Runtime transports must allocate the requested isolated session. The only
/// output channel is a sequence of typed protocol events for this invocation.
pub trait SessionTransport {
    fn open_new(
        &mut self,
        session: &Session,
        system: &str,
        facts: &[String],
        emit: &mut dyn FnMut(Event),
    ) -> Result<()>;
}
pub enum Event {
    Started(String),
    Handoff(String),
    PeerCompleted,
    CodexCompleted { error: bool },
    ClaudeResult { success: bool },
    AcpStop { reason: String },
    ProtocolError,
    Exit(i32),
}
pub struct ProtocolAdapter<T>(pub T);
impl<T: SessionTransport> VNextOrchestrationEngine for ProtocolAdapter<T> {
    fn start_new(&mut self, s: &Session, system: &str, facts: &[String]) -> Result<Stream> {
        let mut out = Stream {
            session_id: String::new(),
            staged_report: None,
            terminal: None,
            error: false,
            exit_code: None,
        };
        self.0.open_new(s, system, facts, &mut |event| {
            use Event::*;
            if out.exit_code.is_some() {
                out.error = true;
                return;
            }
            if let Started(id) = event {
                if !out.session_id.is_empty() || id != s.native_session_id {
                    out.error = true
                }
                out.session_id = id;
                return;
            }
            if out.session_id.is_empty() {
                out.error = true;
                return;
            }
            if let Exit(code) = event {
                out.exit_code = Some(code);
                return;
            }
            if out.terminal.is_some() {
                out.error = true;
                return;
            }
            match (s.engine_id, event) {
                (_, Handoff(report)) if out.staged_report.is_none() => {
                    out.staged_report = Some(report)
                }
                (Engine::PeerCore, PeerCompleted)
                | (Engine::Codex, CodexCompleted { error: false })
                | (Engine::ClaudeCode, ClaudeResult { success: true }) => {
                    out.terminal = Some(s.engine_id.terminal().into())
                }
                (Engine::AcpGemini | Engine::AcpOpenCode, AcpStop { reason }) => {
                    out.terminal = Some(reason)
                }
                _ => out.error = true,
            }
        })?;
        Ok(out)
    }
}
