use super::*;
use proptest::prelude::*;

#[test]
fn property_mentions_match_utf16_boundaries() {
    let home = tempfile::tempdir().unwrap();
    let profiles = BotProfileStore::new(home.path());
    let members = ["a", "b"].map(|id| {
        profiles
            .create(&crate::CreateBotProfile {
                workspace_id: id,
                display_name: id,
                managed: false,
                agent_conversation_id: id,
                avatar_salt: "",
            })
            .unwrap()
            .0
    });
    proptest!(|(prefix in ".{0,8}", reversed in any::<bool>(), variant in 0usize..5)| {
        let text = format!("{prefix}🙂界🙂");
        let n = prefix.encode_utf16().count();
        let left = usize::from(reversed);
        let right = 1 - left;
        let mention = |member: usize, start, end| GroupMention {
            bot_id: members[member].workspace_id.clone(),
            start,
            end,
        };
        let middle = match variant {
            1 => (n + 1, n + 3),
            2 => (n + 2, n + 6),
            3 => (n, n + 3),
            4 => (n + 2, n + 2),
            _ => (n + 2, n + 3),
        };
        let spans = [
            mention(left, n + 3, n + 5),
            mention(right, middle.0, middle.1),
            mention(left, n, n + 2),
        ];
        let actual = mention_route(&members, &spans, &text);
        if variant == 0 {
            prop_assert_eq!(
                actual.unwrap(),
                vec![
                    members[left].workspace_id.clone(),
                    members[right].workspace_id.clone()
                ]
            );
        } else {
            prop_assert_eq!(actual.unwrap_err().code, "INVALID_GROUP_MENTION");
        }
    });
}
