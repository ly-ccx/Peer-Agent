//! Local daemon administration. Commands share the desktop's authenticated
//! RPC surface and never open a listener or touch pairing storage directly.
use crate::{finish_stdout, workspace_rpc};
use peer_protocol::CliExit;
use serde_json::{Value, json};
use std::io::{self, Write};

pub const USAGE: &str = "Usage:
  peer daemon pair [--enable] [--json]
  peer daemon pair --pending [--json]
  peer daemon pair --confirm <confirmation_id> <fingerprint> [--json]
  peer daemon devices [--json]
  peer daemon revoke <device_id> [--json]

--enable explicitly enables remote access and selects LAN discovery if no channel is configured.
Scan or paste the link within 5 minutes, then compare the phone's code with --pending.
";

#[derive(Debug, PartialEq, Eq)]
pub enum Operation {
    Pair { enable: bool },
    Pending,
    Confirm { id: String, fingerprint: String },
    Devices,
    Revoke { id: String },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    operation: Operation,
    json: bool,
}

pub(crate) fn parse(args: &[String]) -> Option<Options> {
    let json_count = args.iter().filter(|arg| arg.as_str() == "--json").count();
    if json_count > 1 {
        return None;
    }
    let args: Vec<_> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| *arg != "--json")
        .collect();
    let valid_positional = |value: &str| !value.is_empty() && !value.starts_with("--");
    let operation = match args.as_slice() {
        ["pair"] => Operation::Pair { enable: false },
        ["pair", "--enable"] => Operation::Pair { enable: true },
        ["pair", "--pending"] => Operation::Pending,
        ["pair", "--confirm", id, fingerprint]
            if valid_positional(id)
                && fingerprint.len() == 6
                && fingerprint.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            Operation::Confirm {
                id: (*id).to_owned(),
                fingerprint: (*fingerprint).to_owned(),
            }
        }
        ["devices"] => Operation::Devices,
        ["revoke", id] if valid_positional(id) => Operation::Revoke {
            id: (*id).to_owned(),
        },
        _ => return None,
    };
    Some(Options {
        operation,
        json: json_count != 0,
    })
}

pub fn run(options: Options) -> io::Result<CliExit> {
    let home =
        peer_protocol::data_home().ok_or_else(|| io::Error::other("data home unavailable"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        let mut client = workspace_rpc::connect(&home).await?;
        use workspace_rpc::request;
        match &options.operation {
            Operation::Pair { enable } => {
                if *enable {
                    let status = request(&mut client, "remoteAccess.status", json!({})).await?;
                    let unconfigured = status["relayUrl"].is_null()
                        && status["directEndpoints"].as_array().is_some_and(Vec::is_empty);
                    if status["enabled"] == false || (unconfigured && status["lanDiscoveryEnabled"] == false) {
                        let mut patch = json!({ "expectedRevision": status["revision"], "enabled": true });
                        if unconfigured { patch["lanDiscoveryEnabled"] = true.into(); }
                        request(&mut client, "remoteAccess.setConfig", patch).await?;
                    }
                }
                request(&mut client, "remoteAccess.createPairing", json!({})).await
            }
            Operation::Pending => request(&mut client, "remoteAccess.status", json!({}))
                .await.map(|status| json!({ "ok": true, "pendingConfirmations": status["pendingConfirmations"] })),
            Operation::Confirm { id, fingerprint } => request(
                &mut client, "remoteAccess.confirmPairing",
                json!({ "confirmationId": id, "fingerprint": fingerprint }),
            ).await,
            Operation::Devices => request(&mut client, "remoteAccess.listDevices", json!({})).await,
            Operation::Revoke { id } => request(
                &mut client, "remoteAccess.revokeDevice", json!({ "deviceId": id }),
            ).await,
        }
    });

    match result {
        Ok(receipt) => {
            let mut out = io::stdout().lock();
            if options.json {
                // The QR and URI carry the same credential. This explicit
                // output is the only place the CLI emits the invitation.
                let mut output = receipt;
                if let Some(object) = output.as_object_mut() {
                    object.remove("qr");
                }
                finish_stdout(writeln!(out, "{output}"))?;
            } else {
                finish_stdout(write_human(&mut out, &options.operation, &receipt))?;
            }
            Ok(CliExit::Ok)
        }
        Err(mut error) => {
            if error["code"] == "REMOTE_ACCESS_DISABLED" {
                error["message"] =
                    "Remote access is off. Run peer daemon pair --enable to turn it on.".into();
            }
            if options.json {
                finish_stdout(writeln!(io::stdout().lock(), "{error}"))?;
            } else {
                writeln!(
                    io::stderr().lock(),
                    "{}",
                    error["message"]
                        .as_str()
                        .unwrap_or("Daemon remote access request failed.")
                )?;
            }
            Ok(CliExit::Runtime)
        }
    }
}

fn write_human(out: &mut impl Write, operation: &Operation, receipt: &Value) -> io::Result<()> {
    match operation {
        Operation::Pair { .. } => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis() as u64;
            let remaining = receipt["expiresAtMs"]
                .as_u64()
                .unwrap_or(now)
                .saturating_sub(now)
                .div_ceil(1_000);
            writeln!(
                out,
                "Pairing link · {:02}:{:02} remaining · share only with your device",
                remaining / 60,
                remaining % 60
            )?;

            writeln!(
                out,
                "{}",
                receipt["uri"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("pairing link missing"))?
            )?;
            writeln!(
                out,
                "After opening the link, see the host's code with peer daemon pair --pending."
            )
        }
        Operation::Pending => {
            if let Some(pending) = receipt["pendingConfirmations"].as_array()
                && !pending.is_empty()
            {
                for item in pending {
                    writeln!(
                        out,
                        "{}  {}  {}",
                        item["confirmationId"].as_str().unwrap_or(""),
                        item["fingerprint"].as_str().unwrap_or(""),
                        item["channel"].as_str().unwrap_or("")
                    )?;
                }
                writeln!(
                    out,
                    "Compare with the phone, then run peer daemon pair --confirm <confirmation_id> <fingerprint>."
                )
            } else {
                writeln!(out, "No phone is waiting for confirmation.")
            }
        }
        Operation::Confirm { .. } => writeln!(
            out,
            "Host code confirmed. The device must finish its identity proof."
        ),
        Operation::Devices => {
            if let Some(devices) = receipt["devices"].as_array()
                && !devices.is_empty()
            {
                for device in devices {
                    writeln!(
                        out,
                        "{} ({})  {}  last active {} ms Unix time",
                        device["deviceName"].as_str().unwrap_or(""),
                        device["deviceId"].as_str().unwrap_or(""),
                        device["channel"].as_str().unwrap_or("disconnected"),
                        device["lastActiveAtMs"].as_u64().unwrap_or(0)
                    )?;
                }
                Ok(())
            } else {
                writeln!(out, "No paired devices.")
            }
        }
        Operation::Revoke { .. } => {
            if receipt["revoked"] == true {
                writeln!(out, "Device revoked.")?;
            } else {
                writeln!(out, "No active grant for that device.")?;
            }
            if receipt["relayCleanupPending"] == true {
                writeln!(out, "Relay token retirement is pending.")
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).into()).collect()
    }

    #[test]
    fn remote_access_is_only_enabled_by_the_pair_enable_switch() {
        assert_eq!(
            parse(&input(&["pair", "--json"])),
            Some(Options {
                operation: Operation::Pair { enable: false },
                json: true,
            })
        );
        assert_eq!(
            parse(&input(&["pair", "--enable"])).unwrap().operation,
            Operation::Pair { enable: true }
        );
        assert_eq!(
            parse(&input(&["devices", "--json"])).unwrap().operation,
            Operation::Devices
        );
        assert_eq!(
            parse(&input(&["revoke", "phone"])).unwrap().operation,
            Operation::Revoke { id: "phone".into() }
        );
        for args in [
            &["pair", "--json", "--json"][..],
            &["devices", "--enable"],
            &["revoke"],
            &["pair", "--confirm", "id", "12"],
        ] {
            assert!(parse(&input(args)).is_none());
        }
    }
}
