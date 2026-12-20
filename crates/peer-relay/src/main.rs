#![forbid(unsafe_code)]

use peer_relay::{Error, Relay, RoutingToken};
use std::sync::Arc;
use tokio::net::TcpListener;
use zeroize::Zeroizing;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let address = std::env::var("PEER_RELAY_LISTEN").unwrap_or_else(|_| "127.0.0.1:7443".into());
    let host_id = std::env::var("PEER_RELAY_HOST_ID").map_err(|_| Error::Unavailable)?;
    let hex =
        Zeroizing::new(std::env::var("PEER_RELAY_HOST_KEY_HEX").map_err(|_| Error::Unavailable)?);
    if hex.len() != 64 || !hex.is_ascii() {
        return Err(Error::Invalid);
    }
    let mut key = Zeroizing::new([0; 32]);
    for (index, byte) in key.iter_mut().enumerate() {
        *byte =
            u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).map_err(|_| Error::Invalid)?;
    }
    let relay = Arc::new(Relay::default());
    relay.provision_host(host_id, RoutingToken::from_bytes(*key))?;
    relay.serve(TcpListener::bind(address).await?).await
}
