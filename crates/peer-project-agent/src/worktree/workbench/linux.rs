use super::*;
#[cfg(target_os = "linux")]
use std::{fs, io::Read};
#[cfg(target_os = "linux")]
pub(super) fn listen(pids: &BTreeSet<u32>, until: Instant) -> Probe<Ports> {
    let mut ports = Ports::new();
    let mut tables = BTreeMap::new();
    for &pid in pids {
        budget(until)?;
        let root = std::path::PathBuf::from(format!("/proc/{pid}"));
        let ns = fs::read_link(root.join("ns/net")).map_err(io)?;
        let mut inodes = BTreeSet::new();
        for fd in fs::read_dir(root.join("fd")).map_err(io)? {
            budget(until)?;
            let link = match fs::read_link(fd.map_err(io)?.path()) {
                Ok(link) => link,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(io(err)),
            };
            if let Some(id) = link
                .to_str()
                .and_then(|s| s.strip_prefix("socket:[")?.strip_suffix(']'))
            {
                inodes.insert(id.to_owned());
            }
        }
        if let std::collections::btree_map::Entry::Vacant(entry) = tables.entry(ns.clone()) {
            let mut table = BTreeMap::new();
            for name in ["net/tcp", "net/tcp6"] {
                let file = match fs::File::open(root.join(name)) {
                    Ok(file) => file,
                    Err(err)
                        if name == "net/tcp6" && err.kind() == std::io::ErrorKind::NotFound =>
                    {
                        continue;
                    }
                    Err(err) => return Err(io(err)),
                };
                let mut text = String::new();
                file.take((LIMIT + 1) as u64)
                    .read_to_string(&mut text)
                    .map_err(io)?;
                if text.len() > LIMIT {
                    return Err("unavailable");
                }
                parse(&text, &mut table);
            }
            entry.insert(table);
        }
        if fs::read_link(root.join("ns/net")).map_err(io)? != ns {
            return Err("unattributed");
        }
        ports.insert(
            pid,
            inodes
                .iter()
                .filter_map(|id| tables[&ns].get(id).copied())
                .collect(),
        );
    }
    Ok(ports)
}

fn parse(text: &str, table: &mut BTreeMap<String, u16>) {
    for row in text.lines().skip(1) {
        let fields: Vec<_> = row.split_ascii_whitespace().collect();
        if fields.get(3) == Some(&"0A")
            && let Some(inode) = fields.get(9)
            && let Some((_, hex)) = fields[1].rsplit_once(':')
            && let Ok(port) = u16::from_str_radix(hex, 16)
        {
            table.insert(inode.to_string(), port);
        }
    }
}
#[test]
fn adr160_procfs_socket_inode_filters_non_listeners() {
    let mut table = BTreeMap::new();
    parse(
        "sl local_address rem_address st tx_queue tr retrnsmt uid timeout inode
        0: 0100007F:1F90 00000000:0000 0A 0 0 0 501 0 123
        1: 0100007F:1F91 0100007F:1F90 01 0 0 0 501 0 124
        2: 00000000000000000000000000000000:1F92 0000:0000 0A 0 0 0 502 0 125
        malformed",
        &mut table,
    );
    assert_eq!(
        table,
        BTreeMap::from([("123".into(), 8080), ("125".into(), 8082)])
    );
}
#[cfg(all(test, target_os = "linux"))]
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
