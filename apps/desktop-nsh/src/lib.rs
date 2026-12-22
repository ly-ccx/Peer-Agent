//! Pure-Rust Peer Desktop shell powered by `longbridge/nsh v0.10.1`
//! (`js` feature disabled, zero QuickJS, zero Electron) connected directly
//! in-process to `peer_core_rpc::LocalCoreClient`.

mod local_time;
pub mod platform;
pub mod rpc;
pub mod state;
pub mod state_wave4;
pub mod ui;
pub mod updater;
