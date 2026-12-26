use super::support::*;

#[test]
fn cli_help_and_usage_errors_stay_consistent() {
    let start_help = run_raw(&["core", "start", "--help"]);
    assert!(start_help.status.success());
    let start_text = String::from_utf8_lossy(&start_help.stdout);
    for needle in [
        "--data-listen",
        "--admin-listen",
        "SHIORI_ALLOW_REMOTE_BIND=1",
        "loopback",
    ] {
        assert!(
            start_text.contains(needle),
            "missing {needle}: {start_text}"
        );
    }
    for command in ["restart", "upgrade"] {
        let help = run_raw(&["core", command, "--help"]);
        assert!(help.status.success(), "core {command} --help failed");
        let text = String::from_utf8_lossy(&help.stdout);
        assert!(
            text.contains("preserves TCP listeners"),
            "missing listener note: {text}"
        );
        assert!(
            text.contains("SHIORI_ALLOW_REMOTE_BIND=1"),
            "missing remote bind note: {text}"
        );
    }
    let search_help = run_raw(&["search-service", "set", "--help"]);
    assert!(search_help.status.success());
    let search_text = String::from_utf8_lossy(&search_help.stdout);
    for needle in [
        "--enabled <true|false>",
        "--endpoint",
        "--idempotency-key",
        "SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1",
    ] {
        assert!(
            search_text.contains(needle),
            "missing {needle}: {search_text}"
        );
    }
    let missing = run_raw(&["search-service", "set", "--endpoint", "127.0.0.1:19001"]);
    assert!(!missing.status.success());
    assert_eq!(missing.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("--enabled"), "{stderr}");
    let tenant_help = run_raw(&["hub", "tenant", "--help"]);
    assert!(tenant_help.status.success());
    let tenant_text = String::from_utf8_lossy(&tenant_help.stdout);
    for needle in ["list", "get", "set-quota"] {
        assert!(
            tenant_text.contains(needle),
            "missing {needle}: {tenant_text}"
        );
    }
    let failover_help = run_raw(&["hub", "library", "failover", "--help"]);
    assert!(failover_help.status.success());
    let failover_text = String::from_utf8_lossy(&failover_help.stdout);
    for needle in [
        "--alias",
        "--library",
        "--runtime-dir",
        "--data-address",
        "--admin-address",
        "--admin-token-file",
        "--timeout-seconds",
    ] {
        assert!(
            failover_text.contains(needle),
            "missing {needle}: {failover_text}"
        );
    }
    let unknown = run_raw(&["hub", "tenant", "not-a-command"]);
    assert!(!unknown.status.success());
    assert_eq!(unknown.status.code(), Some(2));
}
