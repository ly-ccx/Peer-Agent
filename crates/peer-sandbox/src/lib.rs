#![forbid(unsafe_code)]

//! Local execution and policy primitives for ADR 156.
//! The host owns permission, action identity and settlement.

pub mod claude_shell_gate;
pub mod egress_proxy;
pub mod hooks;
pub mod sandbox;
