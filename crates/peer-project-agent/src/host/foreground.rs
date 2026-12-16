//! Host admission and durable generation changes share the registration fence.
use super::*;
use crate::vnext::{actions::acquire_fence, projection::Main};
use peer_store::matter::v10 as db;

pub(super) struct Foreground {
    pub kernel: db::MatterKernelV10,
    pub bot: String,
    pub logical: String,
    pub head: db::ForegroundHead,
}
pub(super) fn error(e: db::Error) -> ProjectError {
    ProjectError::code(match e {
        db::Error::OperationConflict => "HANDOFF_OPERATION_CONFLICT",
        db::Error::Conflict => "HANDOFF_SOURCE_CHANGED",
        db::Error::Fenced => "LEASE_REQUIRED",
        _ => "MATTER_STORE_UNAVAILABLE",
    })
}
impl Foreground {
    pub(super) fn open(host: &NativeProjectHost, p: &BotProfile) -> Result<Self, ProjectError> {
        let bot = p
            .registration_id
            .clone()
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let kernel = db::MatterKernelV10::open_live(&host.data_home).map_err(error)?;
        let logical = kernel
            .logical_for_bot(&p.workspace_id, &bot)
            .map_err(error)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let head = kernel
            .foreground_head(&p.workspace_id, &bot, &logical)
            .map_err(error)?;
        Ok(Self {
            kernel,
            bot,
            logical,
            head,
        })
    }
    pub(super) fn fence<'a>(
        &mut self,
        host: &'a NativeProjectHost,
        w: &'a str,
    ) -> Result<db::Fence<'a>, ProjectError> {
        let f = acquire_fence(
            host,
            &mut self.kernel,
            Main {
                workspace: w,
                bot: &self.bot,
                logical: &self.logical,
            },
            None,
        )
        .map_err(|_| ProjectError::code("LEASE_REQUIRED"))?;
        Ok(db::Fence {
            workspace: w,
            owner: host.host_id(),
            generation: f.generation,
            now: f.now,
        })
    }
    pub(super) fn rotate(
        &mut self,
        host: &NativeProjectHost,
        w: &str,
        key: &str,
        digest: &str,
        target: Option<&db::FrozenRuntime>,
    ) -> Result<db::ForegroundHead, ProjectError> {
        let f = self.fence(host, w)?;
        self.kernel
            .rotate_foreground(
                db::Operation { fence: f, key },
                &self.bot,
                &self.logical,
                self.head.revision,
                digest,
                target,
            )
            .map_err(error)
    }
}
