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

fn run_with(env: &[(&str, &str)]) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_loom"));
    c.env_remove("LOOM_API_TOKEN").env_remove("LOOM_ALLOW_INSECURE").env_remove("LOOM_PROTECT_PROXY");
    for (k, v) in env {
        c.env(k, v);
    }
    c.output().unwrap()
}

#[test]
fn it_refuses_to_listen_on_the_network_without_a_token() {
    let o = run_with(&[("LOOM_LISTEN", "0.0.0.0:0")]);
    assert_eq!(o.status.code(), Some(2));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("refusing to listen") && err.contains("LOOM_API_TOKEN"), "{err}");
}

#[test]
fn a_weak_or_unusable_token_setting_stops_it_starting() {
    for env in [
        vec![("LOOM_API_TOKEN", "short")],
        vec![("LOOM_PROTECT_PROXY", "1")], // nothing to check against
    ] {
        let o = run_with(&env);
        assert_eq!(o.status.code(), Some(2), "{env:?}");
        assert!(!String::from_utf8_lossy(&o.stderr).is_empty());
    }
}
