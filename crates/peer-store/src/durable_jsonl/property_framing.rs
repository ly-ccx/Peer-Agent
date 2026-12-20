use super::*;
use proptest::prelude::*;
use serde_json::json;

proptest! {
    // B1. Frame offsets come from encoding each input row, before cropping.
    #[test]
    fn property_io_jsonl_prefix_and_record_budget(
        records in prop::collection::vec(prop::option::of("[a-z界🙂]{0,7}"), 1..8),
        byte in any::<usize>(),
        margin in -1isize..=1,
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("log");
        let mut bytes = Vec::new();
        let mut ends = Vec::new();
        let mut largest = 0;
        for item in records {
            let row = item.map(|content| json!({"content":content}));
            let line = row.as_ref().map(Value::to_string).unwrap_or_default();
            largest = largest.max(line.len());
            bytes.extend(line.bytes());
            bytes.push(b'\n');
            ends.push((bytes.len(), row));
        }
        let cut = byte % (bytes.len() + 1);
        fs::write(&path, &bytes[..cut]).unwrap();
        let expected: Vec<_> = ends
            .iter()
            .take_while(|(end, _)| *end <= cut)
            .map(|(_, v)| v.clone())
            .collect();
        let mut seen = Vec::new();
        scan_framed_records(&path, 0, largest, true, None, |_, row| {
            seen.push(row);
            Ok(())
        })
        .unwrap();
        prop_assert_eq!(seen, expected);
        let strict = scan_framed_records(&path, 0, largest, false, None, |_, _| Ok(()));
        if cut > 0 && bytes[cut - 1] != b'\n' {
            prop_assert_eq!(strict.unwrap_err(), StoreError::HistoryCorrupt);
        } else {
            prop_assert!(strict.is_ok());
        }
        prop_assert_eq!(fs::read(&path).unwrap(), &bytes[..cut]);
        fs::write(&path, &bytes).unwrap();
        let budget = largest.saturating_add_signed(margin);
        let result = scan_framed_records(&path, 0, budget, false, None, |_, _| Ok(()));
        if largest > budget {
            prop_assert_eq!(result.unwrap_err(), StoreError::HistoryLimit);
        } else {
            prop_assert!(result.is_ok());
        }
    }
}
