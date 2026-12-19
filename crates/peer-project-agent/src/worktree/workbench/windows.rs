use super::*;
#[cfg(windows)]
pub(super) fn listen(pids: &BTreeSet<u32>, until: Instant) -> Probe<Ports> {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new(
        peer_store::windows_system_directory()
            .ok_or("unavailable")?
            .join("netstat.exe"),
    );
    cmd.creation_flags(0x08000000).args(["-a", "-n", "-o"]);
    let output = command(cmd, until)?;
    Ok(parse(pids, &output))
}
fn parse(pids: &BTreeSet<u32>, output: &str) -> Ports {
    let mut ports = Ports::new();
    for row in output.lines() {
        let fields: Vec<_> = row.split_ascii_whitespace().collect();
        if let ["TCP", local, _, "LISTENING", pid] = fields.as_slice()
            && let Ok(pid) = pid.parse::<u32>()
            && pids.contains(&pid)
            && let Some((_, port)) = local.rsplit_once(':')
            && let Ok(port) = port.parse::<u16>()
        {
            ports.entry(pid).or_default().insert(port);
        }
    }
    ports
}

#[test]
fn adr160_netstat_only_reports_verified_tcp_listeners() {
    let rows = "TCP 127.0.0.1:4001 0.0.0.0:0 LISTENING 11
              TCP [::]:4002 [::]:0 LISTENING 11
              TCP 127.0.0.1:4003 0.0.0.0:0 LISTENING 12
              UDP 127.0.0.1:4004 *:* 11
              TCP 127.0.0.1:4005 127.0.0.1:4006 ESTABLISHED 11";
    assert_eq!(
        parse(&BTreeSet::from([11]), rows),
        Ports::from([(11, BTreeSet::from([4001, 4002]))])
    );
}
