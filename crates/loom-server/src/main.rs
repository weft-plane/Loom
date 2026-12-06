use loom_server::gateway;
use std::{net::SocketAddr, sync::Arc};

const USAGE: &str = "loom: a control plane for agent context

USAGE:
    loom [--version | --help]

Loom is configured with environment variables:
    LOOM_LISTEN                 address to listen on (default 127.0.0.1:7070)
    LOOM_ANTHROPIC_UPSTREAM     upstream for Anthropic-style paths (default https://api.anthropic.com)
    LOOM_OPENAI_UPSTREAM        upstream for OpenAI-style paths (default https://api.openai.com)
    LOOM_DB                     SQLite file for recorded sessions (default loom.db)
    LOOM_SUMMARIZER_MODEL       model used for summaries (see the README for the other LOOM_SUMMARIZER_* variables)
    LOOM_EMBEDDINGS_MODEL       embeddings model for relevance by meaning (with LOOM_EMBEDDINGS_URL, _API_KEY)
    LOOM_API_TOKEN              require this token (or alice:secret,bob:secret) for the control API; needed to listen beyond loopback
    LOOM_PROTECT_PROXY=1        also require x-loom-token on proxied model requests
    LOOM_ALLOW_INSECURE=1       listen beyond loopback without a token (only on a trusted network)
    LOOM_OTLP_ENDPOINT          OpenTelemetry collector to export traces to (default: none)
    RUST_LOG                    log filter (default loom_server=info)

Then point an agent at it: ANTHROPIC_BASE_URL=http://localhost:7070, or OPENAI_BASE_URL=http://localhost:7070/v1.
Web UI: http://localhost:7070   Metrics: http://localhost:7070/metrics
";

/// True when Windows made this console just for us (the program was double-clicked, not started from a
/// terminal). Then nobody can read an error once the window closes, and a browser should be opened.
#[cfg(windows)]
fn double_clicked() -> bool {
    extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    }
    let mut list = [0u32; 4];
    // SAFETY: `list` is valid for the 4 entries we say it holds.
    unsafe { GetConsoleProcessList(list.as_mut_ptr(), 4) == 1 }
}
#[cfg(not(windows))]
fn double_clicked() -> bool {
    false
}

/// Print an error and leave. A double-clicked window waits for Enter so the message can be read.
fn die(msg: &str, code: i32) -> ! {
    eprintln!("loom: {msg}");
    if double_clicked() {
        eprintln!("\nPress Enter to close this window.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    std::process::exit(code);
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    let _ = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(not(windows))]
    let _ = url;
}

#[tokio::main]
async fn main() {
    if let Some(arg) = std::env::args().nth(1) {
        match arg.as_str() {
            "-V" | "--version" => println!("loom {}", env!("CARGO_PKG_VERSION")),
            "-h" | "--help" => print!("{USAGE}"),
            other => {
                eprintln!(
                    "loom: unknown argument {other:?}

{USAGE}"
                );
                std::process::exit(2);
            }
        }
        return;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "loom_server=info".into()),
        )
        .init();

    let anthropic = std::env::var("LOOM_ANTHROPIC_UPSTREAM")
        .or_else(|_| std::env::var("LOOM_UPSTREAM"))
        .unwrap_or_else(|_| "https://api.anthropic.com".into());
    let openai = std::env::var("LOOM_OPENAI_UPSTREAM").unwrap_or_else(|_| "https://api.openai.com".into());
    let listen: SocketAddr = std::env::var("LOOM_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:7070".into())
        .parse()
        .expect("LOOM_LISTEN must be host:port");

    let auth = match loom_server::auth::Auth::from_env() {
        Ok(a) => a,
        Err(e) => die(&e.to_string(), 2),
    };
    let allow_insecure = std::env::var("LOOM_ALLOW_INSECURE").is_ok_and(|v| matches!(v.as_str(), "1" | "true" | "yes"));
    if let Err(e) = loom_server::auth::check_bind(listen, &auth, allow_insecure) {
        die(&e.to_string(), 2);
    }
    if !listen.ip().is_loopback() && !auth.enabled() {
        tracing::warn!(%listen, "listening beyond loopback with no authentication (LOOM_ALLOW_INSECURE is set)");
    }
    let mut state = gateway::State::new(anthropic.clone(), openai.clone()).with_auth(auth.clone());
    if auth.enabled() {
        tracing::info!("control API, live events and metrics require a token (LOOM_API_TOKEN)");
    }
    let db = std::env::var("LOOM_DB").unwrap_or_else(|_| "loom.db".into());
    // Fail open: if the store can't open, keep proxying without recording.
    match loom_store::Store::open(&db).await {
        Ok(store) => {
            tracing::info!(%db, "store ready");
            state = state.with_store(Arc::new(store));
            match loom_server::summarizer::SummarizerConfig::from_env(&anthropic, &openai) {
                Some(cfg) => {
                    tracing::info!(model = %cfg.model, url = %cfg.url, provider = ?cfg.provider, "summarizer enabled");
                    state = state.with_summarizer(cfg);
                }
                None => tracing::info!(
                    "no summarizer configured (set LOOM_SUMMARIZER_MODEL); Enforce can only keep or drop"
                ),
            }
        }
        Err(e) => tracing::error!(%db, error = %e, "store unavailable; proxying without recording"),
    }
    if state.store.is_some() {
        if let Some(cfg) = loom_server::embeddings::EmbedConfig::from_env(&openai) {
            tracing::info!(model = %cfg.model, url = %cfg.url, "embeddings enabled: relevance by meaning, similarity edges");
            state = state.with_embeddings(cfg);
        }
    }
    if let Some(cfg) = loom_server::telemetry::OtlpConfig::from_env() {
        tracing::info!(url = %cfg.url, "exporting OpenTelemetry traces");
        state = state.with_otlp(cfg);
    }
    let app = gateway::router(Arc::new(state));
    let listener = match tokio::net::TcpListener::bind(listen).await {
        Ok(l) => l,
        Err(e) => die(
            &format!("cannot listen on {listen}: {e}. Is another Loom already running there? Close it, or set LOOM_LISTEN to another port."),
            1,
        ),
    };
    tracing::info!(%listen, %anthropic, %openai, "loom listening");
    let url = format!(
        "http://{}",
        if listen.ip().is_unspecified() { format!("localhost:{}", listen.port()) } else { listen.to_string() }
    );
    println!("\nLoom is running. Open {url} in your browser. Close this window (or press Ctrl+C) to stop it.\n");
    if double_clicked() {
        open_browser(&url);
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("serve");
}
