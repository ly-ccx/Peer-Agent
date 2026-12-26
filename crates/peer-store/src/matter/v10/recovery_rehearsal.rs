//! Offline M3–M5 rehearsal. No live opener, activation, or mutation of the
//! source. Keep this out of shipping builds until the writer exclusion gate.
use super::*;
use std::{
    fs::File,
    io::{BufReader, Read, Write},
};

struct Witness<'a> {
    id: &'a str,
    conversation: &'a str,
    seq: i64,
    digest: &'a str,
    original: &'a str,
    end: u64,
}

fn stage(
    source: &mut impl Read,
    destination: &mut impl Write,
    rows: &[Witness<'_>],
    approved_seq: i64,
) -> Result<Vec<u64>> {
    let mut previous = 0u64;
    let mut end = 0u64;
    let mut offsets = Vec::new();
    let mut matched = false;
    let first = rows.first().ok_or(Error::Invalid)?;
    let mut ids = std::collections::HashSet::new();
    for (index, row) in rows.iter().enumerate() {
        if row.conversation != first.conversation
            || Some(row.seq) != first.seq.checked_add(index as i64)
            || !ids.insert(row.id)
        {
            return Err(Error::DigestConflict);
        }
        let size = row
            .end
            .checked_sub(previous)
            .filter(|n| (1..=timeline_bytes::MAX_LINE).contains(n))
            .ok_or(Error::DigestConflict)?;
        let mut stored = vec![0; size as usize];
        source.read_exact(&mut stored)?;
        previous = row.end;
        let canonical =
            timeline_bytes::line(row.id, row.conversation, row.seq, row.digest, row.original)?;
        let verified =
            timeline_bytes::verify(&stored, row.id, row.conversation, row.seq, row.digest).is_ok();
        if !verified {
            if row.seq != approved_seq || matched {
                return Err(Error::DigestConflict);
            }
            // Only the precise historical encoder defect is admissible. This
            // counterfactual never supplies bytes or a replacement checksum.
            let mut legacy = serde_json::to_vec(
                &json!({"id":row.id,"conversation":row.conversation,"seq":row.seq,"digest":row.digest,"payload":serde_json::from_str::<Value>(row.original)?}),
            )?;
            legacy.push(b'\n');
            if stored != legacy {
                return Err(Error::DigestConflict);
            }
            matched = true;
        }
        let output = if verified { &stored } else { &canonical };
        destination.write_all(output)?;
        end += output.len() as u64;
        offsets.push(end);
    }
    if !matched || source.read(&mut [0])? != 0 {
        return Err(Error::DigestConflict);
    }
    Ok(offsets)
}

#[test]
fn v10_timeline_19887_offline_copy_preserves_original_and_rejects_ambiguity() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("source");
    let mut writer = std::io::BufWriter::new(File::create_new(&source)?);
    let l = "logical";
    let rate = 0.9286332301022401_f64;
    let golden = timeline_bytes::encode(
        &json!({"message":{"meta":{"runtimeContextUsage":{"cacheHitRate":rate}},"blocks":[null,{"text":"中文\n\""}]}}),
    )?;
    let control = timeline_bytes::encode(
        &json!({"message":{"meta":{"runtimeContextUsage":{"cacheHitRate":0.25}},"blocks":[null,{"n":-0.0,"nested":[1e-25,u64::MAX]}]}}),
    )?;
    let ids: Vec<_> = (1..=19887)
        .map(|i| deterministic_message_id("w", "bot", l, "attempt", &i.to_string(), "answer"))
        .collect();
    let dg = hash(golden.as_bytes());
    let dc = hash(control.as_bytes());
    let mut end = 0;
    let mut rows = vec![];
    for (i, id) in ids.iter().enumerate() {
        let seq = i as i64 + 1;
        let (original, digest) = if seq == 17893 {
            (&golden, &dg)
        } else {
            (&control, &dc)
        };
        let bytes = timeline_bytes::line(id, l, seq, digest, original)?;
        let bytes = if seq == 17893 {
            let mut old = serde_json::to_vec(
                &json!({"id":id,"conversation":l,"seq":seq,"digest":digest,
                "payload":serde_json::from_str::<Value>(&original.replace("0.9286332301022401","0.92863323010224"))?}),
            )?;
            old.push(b'\n');
            old
        } else {
            bytes
        };
        writer.write_all(&bytes)?;
        end += bytes.len() as u64;
        rows.push(Witness {
            id,
            conversation: l,
            seq,
            digest,
            original,
            end,
        });
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    drop(writer);
    let backup = tmp.path().join("backup");
    std::fs::copy(&source, &backup)?;
    File::open(&backup)?.sync_all()?;
    crate::platform::sync_dir(tmp.path())?;
    let original = std::fs::read(&backup)?;
    assert_eq!(original, std::fs::read(&source)?);
    let mut interrupted = [0; 32];
    assert!(
        stage(
            &mut original.as_slice(),
            &mut interrupted.as_mut_slice(),
            &rows,
            17893
        )
        .is_err()
    );
    let mut candidate = tempfile::NamedTempFile::new_in(tmp.path())?;
    let offsets = stage(
        &mut BufReader::new(File::open(&source)?),
        &mut candidate,
        &rows,
        17893,
    )?;
    candidate.as_file().sync_all()?;
    let path = tmp.path().join("candidate");
    candidate.persist_noclobber(&path).map_err(|e| e.error)?;
    crate::platform::sync_dir(tmp.path())?;
    let mut file = File::open(path)?;
    let mut old = File::open(&source)?;
    let (mut start, mut prior, mut conflicts) = (0, 0, 0);
    for (row, offset) in rows.iter().zip(offsets) {
        if timeline_bytes::read(&mut old, prior, row.end, row.id, l, row.seq, row.digest).is_err() {
            assert_eq!(row.seq, 17893);
            conflicts += 1
        }
        timeline_bytes::read(&mut file, start, offset, row.id, l, row.seq, row.digest)?;
        start = offset;
        prior = row.end;
    }
    assert_eq!(conflicts, 1);
    assert_eq!(file.metadata()?.len(), start);
    assert_eq!(std::fs::read(&source)?, original);
    let mut bad = original.clone();
    bad[10] ^= 1;
    assert!(stage(&mut bad.as_slice(), &mut std::io::sink(), &rows, 17893).is_err());
    rows[1].id = rows[0].id;
    assert!(stage(&mut original.as_slice(), &mut std::io::sink(), &rows, 17893).is_err());
    Ok(())
}
