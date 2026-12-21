use existan::auth::AuthConfig;
use existan::console::{self, print_banner, BannerInfo};
use existan::import::{import_help, parse_import_args, run_import};
use existan::plugins::PluginEngine;
use existan::routes::{app_router, open_db, resolve_web_dist};
use existan::state::AppState;
use existan::static_files::web_source_label;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let mut argv = std::env::args().skip(1).peekable();
    match argv.peek().map(String::as_str) {
        Some("import-supabase") => {
            argv.next();
            run_import_cli(argv.collect()).await;
        }
        Some("healthcheck") => {
            argv.next();
            run_healthcheck();
        }
        Some("-h") | Some("--help") | Some("help") => {
            print_help();
        }
        Some(other) if !other.starts_with('-') && other != "serve" => {
            eprintln!("Unknown command: {other}");
            print_help();
            std::process::exit(2);
        }
        Some("serve") => {
            argv.next();
            if argv.peek().is_some() {
                eprintln!("Unexpected arguments after serve");
                print_help();
                std::process::exit(2);
            }
            run_server().await;
        }
        _ => run_server().await,
    }
}

/// Lightweight HEALTHCHECK without curl (L6): TCP connect to local listen port.
fn run_healthcheck() {
    let host = std::env::var("EXISTAN_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("EXISTAN_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8765);
    // Prefer loopback for health even when the server binds 0.0.0.0.
    let connect_host = if host == "0.0.0.0" || host == "::" {
        "127.0.0.1"
    } else {
        host.as_str()
    };
    let addr = format!("{connect_host}:{port}");
    match std::net::TcpStream::connect_timeout(
        &addr.parse().unwrap_or_else(|_| {
            std::net::SocketAddr::from(([127, 0, 0, 1], port))
        }),
        std::time::Duration::from_secs(2),
    ) {
        Ok(_) => std::process::exit(0),
        Err(e) => {
            eprintln!("healthcheck failed: {e}");
            std::process::exit(1);
        }
    }
}

fn print_help() {
    eprintln!(
        "existan - local-first Rust + SQLite backend (Step 4)\n\
         \n\
         Usage:\n\
           existan                 Start HTTP server (default)\n\
           existan serve           Start HTTP server\n\
           existan healthcheck     TCP probe for Docker HEALTHCHECK\n\
           existan import-supabase [options]\n\
           existan --help\n\
           EXISTAN_SETUP_TOKEN     Optional one-time admin setup token\n\
         \n\
         Server env:\n\
           EXISTAN_DB_PATH         SQLite file (default: existan.db)\n\
           EXISTAN_WEB_DIST        Optional disk override for web/dist (else embedded)\n\
           EXISTAN_HOST            Bind host (default: 127.0.0.1)\n\
           EXISTAN_PORT            Bind port (default: 8765)\n\
           EXISTAN_AUTH            1/true force auth; 0/false force open; unset=auto by host\n\
           EXISTAN_COOKIE_SECURE   1 to force Secure session cookies\n\
           EXISTAN_PLUGINS_DIR     Lua plugins directory (default: ./plugins)\n\
           EXISTAN_PLUGIN_HTTP_ALLOWLIST  Comma-separated hosts for existan.http.request\n\
           NO_COLOR              Disable ANSI colors\n\
           FORCE_COLOR           Force ANSI colors even when not a TTY\n\
         \n\
         {}",
        import_help()
    );
}

async fn run_import_cli(args: Vec<String>) {
    console::init_colors();
    // Keep tracing quiet; domain [IMPORT] lines go to stderr via console.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();

    let cfg = match parse_import_args(args) {
        Ok(c) => c,
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("Usage:") {
                eprintln!("{msg}");
                std::process::exit(0);
            }
            eprintln!("import-supabase: {msg}");
            std::process::exit(2);
        }
    };

    match run_import(cfg).await {
        Ok(report) => {
            report.print_summary();
        }
        Err(e) => {
            eprintln!("import-supabase failed: {e}");
            std::process::exit(1);
        }
    }
}

async fn run_server() {
    console::init_colors();
    // Access + domain events print via console; keep tracing for warnings/errors.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();

    let db_path = std::env::var("EXISTAN_DB_PATH").unwrap_or_else(|_| "existan.db".into());
    let web_dist = resolve_web_dist(std::env::var("EXISTAN_WEB_DIST").ok().as_deref());
    let host = std::env::var("EXISTAN_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("EXISTAN_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8765);

    let auth = AuthConfig::from_env(&host);
    let db = open_db(PathBuf::from(&db_path).as_path()).unwrap_or_else(|e| {
        eprintln!("Failed to open database {db_path}: {e}");
        std::process::exit(1);
    });
    let journal = db.journal_mode().unwrap_or_else(|_| "unknown".into());
    let web_label = web_source_label(&web_dist);

    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], port)));
    let listen_url = format!("http://{addr}");

    print_banner(BannerInfo {
        db_path: &db_path,
        journal_mode: &journal,
        web_source: &web_label,
        listen_url: &listen_url,
    });
    if auth.enabled {
        tracing::info!(auth_enabled = true, "local SQLite auth enabled");
    }

    let db = Arc::new(Mutex::new(db));
    let plugins = PluginEngine::shared_from_env(db.clone());
    let state = AppState {
        db,
        web_dist,
        auth_enabled: auth.enabled,
        cookie_secure: auth.cookie_secure,
        plugins,
    };
    let app = app_router(state);

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .unwrap_or_else(|e| {
            eprintln!("Failed to bind {addr}: {e}");
            std::process::exit(1);
        });
    axum::serve(listener, app).await.expect("server error");
}
