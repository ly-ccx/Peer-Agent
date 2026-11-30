use std::process::{Command, Stdio};

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .args(args)
        .env_clear()
        .env("PATH", "/nonexistent")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn lightweight_entries_run_without_js_or_home_and_do_not_emit_terminal_sequences() {
    for args in [&["--version"][..], &["--help"][..]] {
        let result = run(args);
        assert!(result.status.success(), "{:?}", result);
        assert!(!result.stdout.contains(&0x1b));
        assert!(result.stderr.is_empty());
    }
    let result = run(&["doctor"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stdout).contains("data root: failed"));
    assert!(!result.stdout.contains(&0x1b));
}

#[test]
fn non_tty_and_unsupported_execution_fail_without_creating_personal_state() {
    assert_eq!(run(&[]).status.code(), Some(2));
    for args in [&["exec", "hello"][..], &["acp"][..], &["sessions"][..]] {
        let result = run(args);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn explicit_data_home_is_resolved_without_home_and_discovery_never_writes() {
    let root = tempfile::tempdir().unwrap();
    for variable in ["PEER_AGENT_HOME", "PEER_USER_DATA_PATH"] {
        let output = Command::new(env!("CARGO_BIN_EXE_peer-native"))
            .arg("sessions")
            .env_clear()
            .env("PATH", "/nonexistent")
            .env(variable, root.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            output.stderr, b"No sessions.\n",
            "override {variable} must precede HOME lookup"
        );
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }
}

#[test]
fn bot_session_help_and_usage_cover_coordination_and_decisions() {
    let root = run(&["--help"]);
    assert!(String::from_utf8_lossy(&root.stdout).contains("peer bots session <show|decide>"));
    for (action, fragments) in [
        (
            "show",
            &[
                "--coordination",
                "--before-cursor",
                "--limit <1-50>",
                "--follow-up-epoch",
                "latest 20",
            ][..],
        ),
        (
            "decide",
            &[
                "--request-id",
                "--revision",
                "--option",
                "--text",
                "--cancel",
            ][..],
        ),
    ] {
        let help = run(&["bots", "session", action, "--help"]);
        assert!(help.status.success());
        assert!(help.stderr.is_empty());
        assert!(!help.stdout.contains(&0x1b));
        let help = String::from_utf8_lossy(&help.stdout);
        assert!(
            fragments.iter().all(|fragment| help.contains(fragment)),
            "{help}"
        );
    }
    for (args, expected) in [
        (
            &["show", "id", "--limit", "2"][..],
            "require --coordination",
        ),
        (
            &["show", "id", "--before-cursor", "opaque"][..],
            "require --coordination",
        ),
        (
            &["show", "id", "--follow-up-epoch", "3"][..],
            "require --coordination",
        ),
        (
            &["show", "id", "--coordination", "--limit", "0"][..],
            "from 1 to 50",
        ),
        (
            &["show", "id", "--coordination", "--limit", "51"][..],
            "from 1 to 50",
        ),
        (
            &["show", "id", "--coordination", "--limit", "not-a-number"][..],
            "from 1 to 50",
        ),
        (
            &["show", "id", "--coordination", "--limit"][..],
            "requires a value",
        ),
        (
            &[
                "show",
                "id",
                "--coordination",
                "--follow-up-epoch",
                "18446744073709551616",
            ][..],
            "unsigned 64-bit",
        ),
        (
            &["decide", "id", "--revision", "2", "--cancel"][..],
            "--request-id is required",
        ),
        (
            &[
                "decide",
                "id",
                "--request-id",
                "request",
                "--revision",
                "2",
                "--option",
                "yes",
                "--cancel",
            ][..],
            "choose exactly one",
        ),
    ] {
        let mut argv = vec!["bots", "session"];
        argv.extend_from_slice(args);
        let error = run(&argv);
        assert_eq!(error.status.code(), Some(2), "{argv:?}");
        assert!(error.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&error.stderr);
        assert!(stderr.contains(expected), "{stderr}");
    }
}
