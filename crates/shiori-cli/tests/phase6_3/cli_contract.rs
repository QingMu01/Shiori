use super::support::*;
use super::*;

#[test]
fn cli_help_and_usage_errors_stay_consistent() {
    let runtime =
        std::env::temp_dir().join(format!("shiori-cli-phase6-3-help-{}", std::process::id()));
    let _ = fs::remove_dir_all(&runtime);

    let help = run_shiori(&runtime, &["events", "watch", "--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for needle in ["--after-seq", "--limit", "--timeout-ms", "--follow"] {
        assert!(stdout.contains(needle), "missing {needle} in {stdout}");
    }

    let help = run_shiori(&runtime, &["asset", "merge-metadata", "--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for needle in [
        "--asset-id",
        "--base-revision",
        "--expected-revision",
        "--patch",
        "--choices",
        "--dry-run",
        "--idempotency-key",
        "needs_resolution",
    ] {
        assert!(stdout.contains(needle), "missing {needle} in {stdout}");
    }

    let help = run_shiori(&runtime, &["asset", "merge-frame-structure", "--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for needle in [
        "--asset-id",
        "--base-version-id",
        "--expected-version-id",
        "--frame-structure",
        "--choices",
        "--dry-run",
        "--idempotency-key",
    ] {
        assert!(stdout.contains(needle), "missing {needle} in {stdout}");
    }

    let help = run_shiori(&runtime, &["conflict-decisions", "list", "--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for needle in ["--asset-id", "--kind", "--limit", "--cursor"] {
        assert!(stdout.contains(needle), "missing {needle} in {stdout}");
    }

    // Missing required arguments and unknown flags exit with clap's usage code.
    for args in [
        vec!["asset", "merge-metadata"],
        vec!["asset", "merge-frame-structure"],
        vec!["events", "watch", "--unknown-flag"],
        vec!["conflict-decisions", "list", "--limit", "abc"],
    ] {
        let output = run_shiori(&runtime, &args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "expected usage error for {args:?}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let _ = fs::remove_dir_all(&runtime);
}
