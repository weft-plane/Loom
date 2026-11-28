//! The binary's command line: only `--version` and `--help`; everything else is environment.

use std::process::Command;

fn loom(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_loom")).args(args).output().unwrap()
}

#[test]
fn version_prints_the_crate_version_and_exits() {
    for flag in ["--version", "-V"] {
        let o = loom(&[flag]);
        assert!(o.status.success());
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), format!("loom {}", env!("CARGO_PKG_VERSION")));
    }
}

#[test]
fn help_lists_the_settings() {
    let o = loom(&["--help"]);
    assert!(o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    for name in ["LOOM_LISTEN", "LOOM_DB", "LOOM_ANTHROPIC_UPSTREAM", "LOOM_OTLP_ENDPOINT", "ANTHROPIC_BASE_URL"] {
        assert!(out.contains(name), "help mentions {name}");
    }
}

#[test]
fn an_unknown_argument_is_an_error_not_a_silent_start() {
    let o = loom(&["--listen", "0.0.0.0:1"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("unknown argument"));
}
