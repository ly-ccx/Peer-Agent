//! One bounded loopback HTTP owner shared by native OAuth adapters.
use crate::CancellationToken;
use reqwest::Url;
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
#[derive(Debug, Clone, Copy)]
pub(crate) enum Error {
    Redirect,
    Unavailable,
    State,
    Url,
    Failed,
    Timeout,
    Limit,
    Cancelled,
    Denied,
}
pub(crate) async fn listen(configured: &str) -> Result<(TcpListener, String), Error> {
    let mut redirect = Url::parse(configured).map_err(|_| Error::Redirect)?;
    if redirect.scheme() != "http"
        || !matches!(redirect.host_str(), Some("127.0.0.1" | "localhost"))
        || !redirect.username().is_empty()
        || redirect.password().is_some()
        || redirect.query().is_some()
        || redirect.fragment().is_some()
    {
        return Err(Error::Redirect);
    }
    let port = redirect.port().unwrap_or(80);
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
        Ok(listener) => listener,
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
            tokio::time::sleep(Duration::from_millis(350)).await;
            TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                .await
                .map_err(|_| Error::Unavailable)?
        }
        Err(_) => return Err(Error::Unavailable),
    };
    redirect
        .set_port(Some(
            listener
                .local_addr()
                .map_err(|_| Error::Unavailable)?
                .port(),
        ))
        .map_err(|_| Error::Redirect)?;
    Ok((listener, redirect.into()))
}
pub(crate) async fn wait(
    listener: TcpListener,
    redirect: &str,
    authorization: &str,
    cancel: &CancellationToken,
    timeout: Duration,
    allow_denial: bool,
) -> Result<zeroize::Zeroizing<String>, Error> {
    let expected = Url::parse(redirect).map_err(|_| Error::Redirect)?;
    let authorization = Url::parse(authorization).map_err(|_| Error::Url)?;
    let states = authorization
        .query_pairs()
        .filter(|(k, _)| k == "state")
        .collect::<Vec<_>>();
    if states.len() != 1 || states[0].1.is_empty() {
        return Err(Error::State);
    }
    let state = &states[0].1;
    let wait = async {
        for _ in 0..16 {
            let (mut socket, peer) = listener.accept().await.map_err(|_| Error::Failed)?;
            if !peer.ip().is_loopback() {
                continue;
            }
            let request = async {
                let mut bytes = zeroize::Zeroizing::new(Vec::new());
                while !bytes.ends_with(b"\r\n\r\n") {
                    if bytes.len() >= 8192 {
                        return None;
                    }
                    let mut byte = [0];
                    if socket.read(&mut byte).await.ok()? != 1 {
                        return None;
                    }
                    bytes.push(byte[0]);
                }
                let text = std::str::from_utf8(&bytes).ok()?;
                let mut lines = text.lines();
                let mut first = lines.next()?.split(' ');
                if first.next() != Some("GET") {
                    return None;
                }
                let target = first.next()?;
                if target.split('?').next() != Some(expected.path()) {
                    return None;
                }
                if !target.starts_with('/')
                    || target.starts_with("//")
                    || first.next() != Some("HTTP/1.1")
                    || first.next().is_some()
                {
                    return None;
                }
                let hosts = lines
                    .filter_map(|l| l.split_once(':'))
                    .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
                    .map(|(_, v)| v.trim())
                    .collect::<Vec<_>>();
                let host = format!(
                    "{}:{}",
                    expected.host_str()?,
                    expected.port_or_known_default()?
                );
                if hosts.as_slice() != [host.as_str()] {
                    return None;
                }
                let callback = expected.join(target).ok()?;
                if callback.origin() != expected.origin()
                    || callback.path() != expected.path()
                    || callback.fragment().is_some()
                {
                    return None;
                }
                let pairs = callback.query_pairs().collect::<Vec<_>>();
                let returned = pairs
                    .iter()
                    .filter(|(k, _)| k == "state")
                    .collect::<Vec<_>>();
                if returned.len() != 1 || returned[0].1 != *state {
                    return None;
                }
                let errors = pairs.iter().filter(|(k, _)| k == "error").count();
                let codes = pairs
                    .iter()
                    .filter(|(k, _)| k == "code")
                    .collect::<Vec<_>>();
                if allow_denial && errors == 1 && codes.is_empty() {
                    return Some(Err(Error::Denied));
                }
                if errors != 0 || codes.len() != 1 || codes[0].1.is_empty() {
                    return None;
                }
                Some(Ok(zeroize::Zeroizing::new(callback.to_string())))
            };
            let callback = tokio::time::timeout(Duration::from_secs(2), request)
                .await
                .ok()
                .flatten();
            let (status, body) = match &callback {
                Some(Ok(_)) => ("200 OK", callback_html(true, false)),
                Some(Err(Error::Denied)) => ("200 OK", callback_html(false, true)),
                _ => ("400 Bad Request", callback_html(false, false)),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                socket.write_all(response.as_bytes()),
            )
            .await;
            if let Some(result) = callback {
                return result;
            }
        }
        Err(Error::Limit)
    };
    tokio::select! {biased;_=cancel.cancelled()=>Err(Error::Cancelled), result=tokio::time::timeout(timeout,wait)=>result.unwrap_or(Err(Error::Timeout))}
}

fn callback_html(received: bool, denied: bool) -> &'static str {
    // This page is sent before the exchange and verified local write. It is
    // shared by subscription and MCP sign-in and cannot attest to either.
    if received {
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Peer Agent · 已收到授权响应</title><style>:root{color-scheme:light dark}body{margin:0;min-height:100vh;display:grid;place-items:center;font-family:-apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI",sans-serif;background:#f5f5f7;color:#1d1d1f}@media(prefers-color-scheme:dark){body{background:#111214;color:#f5f5f7}.card{background:rgba(28,30,34,.92);border-color:rgba(255,255,255,.1)}}.card{max-width:420px;margin:24px;padding:28px 32px;border-radius:16px;background:rgba(255,255,255,.92);border:1px solid rgba(0,0,0,.08);box-shadow:0 12px 32px rgba(0,0,0,.08)}h1{margin:0 0 10px;font-size:18px;font-weight:600}p{margin:0 0 8px;font-size:14px;line-height:1.55;opacity:.8}.en{font-size:13px;opacity:.65}</style></head><body><main class="card"><h1>已收到授权响应 · Response received</h1><p>还需在应用内确认登录结果。请返回 Peer Agent，在刚才发起登录的位置查看。此页面可以关闭。</p><p class="en">Return to Peer Agent to check the sign-in result where you started. You can close this tab.</p></main></body></html>"#
    } else if denied {
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Peer Agent · 授权已取消</title><style>:root{color-scheme:light dark}body{margin:0;min-height:100vh;display:grid;place-items:center;font-family:-apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI",sans-serif;background:#f5f5f7;color:#1d1d1f}@media(prefers-color-scheme:dark){body{background:#111214;color:#f5f5f7}.card{background:rgba(28,30,34,.92);border-color:rgba(255,255,255,.1)}}.card{max-width:420px;margin:24px;padding:28px 32px;border-radius:16px;background:rgba(255,255,255,.92);border:1px solid rgba(0,0,0,.08);box-shadow:0 12px 32px rgba(0,0,0,.08)}h1{margin:0 0 10px;font-size:18px;font-weight:600}p{margin:0 0 8px;font-size:14px;line-height:1.55;opacity:.8}.en{font-size:13px;opacity:.65}</style></head><body><main class="card"><h1>授权已取消 · Authorization Cancelled</h1><p>授权未完成，请返回 Peer Agent 重试或关闭此标签页。</p><p class="en">Authorization was denied or cancelled. You may close this tab and return to Peer Agent.</p></main></body></html>"#
    } else {
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Peer Agent · 无效回调</title><style>:root{color-scheme:light dark}body{margin:0;min-height:100vh;display:grid;place-items:center;font-family:-apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI",sans-serif;background:#f5f5f7;color:#1d1d1f}@media(prefers-color-scheme:dark){body{background:#111214;color:#f5f5f7}.card{background:rgba(28,30,34,.92);border-color:rgba(255,255,255,.1)}}.card{max-width:420px;margin:24px;padding:28px 32px;border-radius:16px;background:rgba(255,255,255,.92);border:1px solid rgba(0,0,0,.08);box-shadow:0 12px 32px rgba(0,0,0,.08)}h1{margin:0 0 10px;font-size:18px;font-weight:600}p{margin:0 0 8px;font-size:14px;line-height:1.55;opacity:.8}.en{font-size:13px;opacity:.65}</style></head><body><main class="card"><h1>无效授权回调 · Invalid Callback</h1><p>回调参数不完整或状态不匹配，请返回 Peer Agent 重新发起登录。</p><p class="en">Invalid authorization callback. Return to Peer Agent and start login again.</p></main></body></html>"#
    }
}
