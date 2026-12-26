use super::support::*;

#[test]
fn hub_cli_help_lists_coordination_commands() {
    let cases: &[(&[&str], &[&str])] = &[
        (
            &["hub", "--help"],
            &[
                "library", "search", "asset", "preview", "content", "transfer",
            ],
        ),
        (
            &["hub", "library", "--help"],
            &["add", "list", "remove", "probe"],
        ),
        (&["hub", "asset", "--help"], &["get"]),
        (&["hub", "preview", "--help"], &["get", "read"]),
        (&["hub", "content", "--help"], &["read", "inspect"]),
        (
            &["hub", "content", "inspect", "--help"],
            &[
                "--library",
                "--asset-id",
                "--include-units",
                "--units-limit",
                "--units-cursor",
            ],
        ),
        (
            &["hub", "transfer", "--help"],
            &["plan", "commit", "status", "resume", "list"],
        ),
        (
            &["hub", "transfer", "commit", "--help"],
            &[
                "--transfer-id",
                "--plan",
                "--source",
                "--target",
                "--asset-id",
                "--stop-after",
            ],
        ),
    ];
    for (args, expected) in cases {
        let output = run_raw(args);
        assert!(
            output.status.success(),
            "help failed for {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        for token in *expected {
            assert!(
                stdout.contains(token),
                "{args:?} help missing {token}: {stdout}"
            );
        }
    }
    let resume = run_raw(&["hub", "transfer", "resume"]);
    assert_eq!(resume.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&resume.stderr).contains("exactly one of --transfer-id or --all"),
        "{}",
        String::from_utf8_lossy(&resume.stderr)
    );
}
