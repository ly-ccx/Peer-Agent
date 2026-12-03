use super::preview;
use proptest::prelude::*;

proptest! {
    #[test]
    fn property_utf16_budget(
        prefix in 1195usize..1202,
        tail in "[a-z界🙂]{1,8}",
    ) {
        let text = "a".repeat(prefix) + &tail;
        let units: Vec<_> = text.encode_utf16().take(1200).collect();
        let oracle = char::decode_utf16(units)
            .map_while(Result::ok)
            .collect::<String>();
        prop_assert_eq!(preview(&text), oracle);
    }
}
