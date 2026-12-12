use super::*;
pub(super) fn listen(pids: &BTreeSet<u32>, until: Instant) -> Probe<Ports> {
    let ids = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut cmd = std::process::Command::new("/usr/sbin/lsof");
    cmd.args(["-nP", "-a", "-p", &ids, "-iTCP", "-sTCP:LISTEN", "-Fpn"]);
    let output = command(cmd, until)?;
    let mut ports = Ports::new();
    let mut current = None;
    for line in output.lines() {
        if let Some(pid) = line.strip_prefix('p') {
            current = pid.parse::<u32>().ok().filter(|id| pids.contains(id));
        } else if let (Some(pid), Some(name)) = (current, line.strip_prefix('n'))
            && let Some((_, n)) = name.rsplit_once(':')
            && let Ok(port) = n.parse::<u16>()
        {
            ports.entry(pid).or_default().insert(port);
        }
    }
    Ok(ports)
}
#[test]
fn adr160_real_listener() {
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let pid = std::process::id();
    assert!(
        listen(
            &BTreeSet::from([pid]),
            Instant::now() + Duration::from_millis(1500)
        )
        .unwrap()[&pid]
            .contains(&tcp.local_addr().unwrap().port())
    );
}
