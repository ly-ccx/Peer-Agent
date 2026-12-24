//! Compatibility routes for existing clients. Keep new project logic outside this adapter.
pub mod classic;
pub(crate) mod classic_conversations;
pub(crate) mod classic_goal;
pub(crate) mod classic_llm;
pub(crate) mod classic_mcp;
pub(crate) mod classic_skills;
pub(crate) mod classic_streams;
pub(crate) mod classic_usage;
mod routes;
