//! Validate WAL frames before SQLite recovery can silently discard a damaged
//! suffix. Stale frames after a WAL reset carry another salt and are ignored.
use super::*;
use std::io::Read;

fn word(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes[..4].try_into().unwrap())
}
fn checksum(data: &[u8], little: bool, (mut a, mut b): (u32, u32)) -> (u32, u32) {
    let get = |p: &[u8]| {
        if little {
            word(p).swap_bytes()
        } else {
            word(p)
        }
    };
    for pair in data.as_chunks::<8>().0 {
        a = a.wrapping_add(get(pair)).wrapping_add(b);
        b = b.wrapping_add(get(&pair[4..])).wrapping_add(a);
    }
    (a, b)
}
pub(super) fn verify(root: &Path) -> Result<()> {
    let path = root.join("store-index.sqlite-wal");
    let Some((mut file, version)) = files::open(&path, u64::MAX)? else {
        return Ok(());
    };
    if version.size == 0 {
        return Ok(());
    }
    if version.size < 32 {
        return Err(BAD);
    }
    let mut header = [0u8; 32];
    file.read_exact(&mut header).map_err(io)?;
    let little = match word(&header) {
        0x377f0682 => true,
        0x377f0683 => false,
        _ => return Err(BAD),
    };
    let page = word(&header[8..]) as usize;
    if !(512..=65536).contains(&page) || !page.is_power_of_two() {
        return Err(BAD);
    }
    let mut sum = checksum(&header[..24], little, (0, 0));
    if sum != (word(&header[24..]), word(&header[28..])) {
        return Err(BAD);
    }
    let mut frame = vec![0; page + 24];
    let mut remaining = version.size - 32;
    while remaining >= frame.len() as u64 {
        file.read_exact(&mut frame).map_err(io)?;
        if frame[8..16] != header[16..24] {
            break;
        }
        sum = checksum(&frame[24..], little, checksum(&frame[..8], little, sum));
        if sum != (word(&frame[16..]), word(&frame[20..])) {
            return Err(BAD);
        }
        remaining -= frame.len() as u64;
    }
    if files::raw_identity(&path)? != Some(version) {
        return Err(StoreError::VersionChanged);
    }
    Ok(())
}
