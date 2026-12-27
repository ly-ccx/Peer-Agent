#![forbid(unsafe_code)]
// Required fields precede optional extensions. An absent extension stays absent.
macro_rules! records {
    ($($(#[$attr:meta])* $name:ident { $($(#[$fattr:meta])* $key:ident:$ty:ty),* $(,)? } [ $($(#[$oattr:meta])* $opt:ident:$maybe:ty),* $(,)? ])*) => {$(
        #[derive(Debug, Clone, Serialize, Deserialize)]
        $(#[$attr])*
        #[serde(rename_all="camelCase")]
        pub struct $name {
            $($(#[$fattr])* pub $key:$ty,)*
            $(#[serde(default, skip_serializing_if="Option::is_none")] $(#[$oattr])* pub $opt:Option<$maybe>,)*
        }
    )*};
}
pub mod delivery_receipt;
pub mod common;
pub mod conversation;
pub mod lenient;
pub mod matter;
pub mod projection;
mod vocabulary;
use serde::{Serialize, de::DeserializeOwned};
pub use vocabulary::*;
pub trait RpcEndpoint {
    const METHOD: &'static str;
    type Request: Serialize + DeserializeOwned;
    type Response: Serialize + DeserializeOwned;
}
pub trait NotificationSpec {
    const METHOD: &'static str;
    type Payload: Serialize + DeserializeOwned;
}
pub fn decode_notification<N: NotificationSpec>(
    method: &str,
    params: serde_json::Value,
) -> Result<N::Payload, serde_json::Error> {
    if method != N::METHOD {
        return Err(serde::de::Error::custom("notification method mismatch"));
    }
    serde_json::from_value(params)
}
pub mod browser;
pub mod directory;
pub mod driver_ir;
pub mod errors;
pub mod events;
pub mod model_catalog;
pub mod model_routing;
pub mod pages;
pub mod params;
pub mod presence;
pub mod registry;
pub mod reply_trace;
pub mod responses;
pub mod routine;
pub mod runtime_harness;
pub mod runtime_manifest;
#[cfg(test)]
mod tests;
pub mod vault;
pub mod wire;
pub mod worker_delivery;
