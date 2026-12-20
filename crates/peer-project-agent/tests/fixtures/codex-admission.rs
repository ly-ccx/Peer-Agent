// Offline Codex admission endpoint. Exercise the real executable checks and
// stdio/schema probes on Unix and Windows without a runtime or user account.
use std::{env, fs, io, path::Path};

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["--version"] {
        println!("codex-cli 0.174.0");
    } else if args == ["app-server", "generate-json-schema", "--out", "schema"] {
        let dir = Path::new("schema");
        fs::create_dir(dir.join("v2")).unwrap();
        for (name, fields) in [
            (
                "v2/ThreadStartParams",
                "cwd model sandbox approvalPolicy approvalsReviewer",
            ),
            (
                "v2/ThreadResumeParams",
                "threadId cwd model sandbox approvalPolicy approvalsReviewer",
            ),
            ("v2/TurnStartParams", "threadId input model effort"),
            ("v2/TurnInterruptParams", "threadId turnId"),
            (
                "CommandExecutionRequestApprovalParams",
                "itemId threadId turnId",
            ),
            ("FileChangeRequestApprovalParams", "itemId threadId turnId"),
        ] {
            let properties = fields
                .split_whitespace()
                .map(|key| format!(r#""{key}":{{}}"#))
                .collect::<Vec<_>>()
                .join(",");
            fs::write(
                dir.join(format!("{name}.json")),
                format!(r#"{{"properties":{{{properties}}}}}"#),
            )
            .unwrap();
        }
    } else {
        assert_eq!(args, ["app-server", "--stdio"]);
        let mut input = io::stdin().lines();
        let mut expect = |method: &str| {
            assert!(
                input
                    .next()
                    .unwrap()
                    .unwrap()
                    .contains(&format!(r#""method":"{method}""#))
            );
        };
        expect("initialize");
        println!("{}", r#"{"id":1,"result":{"userAgent":"offline"}}"#);
        expect("initialized");
        expect("model/list");
        println!(
            "{}",
            r#"{"id":2,"result":{"data":[{"model":"gpt-5.5","hidden":false,"supportedReasoningEfforts":[{"reasoningEffort":"high"}]}],"nextCursor":null}}"#
        );
    }
}
