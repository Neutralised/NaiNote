#![deny(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use server::http::build_router;
use server::object_store::{DEFAULT_S3_OPERATION_TIMEOUT_SECS, S3Config, S3ObjectStore};
use server::service::exports::{MarkdownZip, PdfExport, run_export_worker};
use server::service::workers::spawn_background_workers;
use server::service::{AppState, ServerConfig};
use server::store::PgStore;
use server::{bind_storage, provision_user};

#[derive(Parser)]
#[command(
    name = "nainote-server",
    about = "NaiNote sync and asset storage service"
)]
struct Cli {
    #[arg(long, env = "DATABASE_URL")]
    database_url: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Args, Clone)]
struct S3Args {
    #[arg(long, env = "S3_ENDPOINT", default_value = "http://127.0.0.1:9000")]
    s3_endpoint: String,

    #[arg(long, env = "S3_PUBLIC_ENDPOINT")]
    s3_public_endpoint: Option<String>,

    #[arg(long, env = "S3_REGION", default_value = "us-east-1")]
    s3_region: String,

    #[arg(long, env = "S3_BUCKET", default_value = "nainote")]
    s3_bucket: String,

    #[arg(long, env = "S3_ACCESS_KEY_ID", default_value = "nainote_s3")]
    s3_access_key_id: String,

    #[arg(
        long,
        env = "S3_SECRET_ACCESS_KEY",
        default_value = "nainote_s3_dev_password"
    )]
    s3_secret_access_key: String,

    #[arg(
        long,
        env = "S3_TIMEOUT_SECS",
        value_parser = clap::value_parser!(u32).range(1..),
        default_value_t = DEFAULT_S3_OPERATION_TIMEOUT_SECS
    )]
    s3_timeout_secs: u32,
}

impl S3Args {
    fn into_config(self) -> S3Config {
        S3Config {
            endpoint: self.s3_endpoint,
            public_endpoint: self.s3_public_endpoint,
            region: self.s3_region,
            bucket: self.s3_bucket,
            access_key_id: self.s3_access_key_id,
            secret_access_key: self.s3_secret_access_key,
            operation_timeout: Duration::from_secs(self.s3_timeout_secs.into()),
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Start the Axum HTTP/WebSocket server and Tokio background workers.
    Serve {
        #[arg(long, env = "LISTEN_ADDR", default_value = "0.0.0.0:3000")]
        listen: SocketAddr,

        #[arg(long, env = "WEB_ORIGIN", default_value = "http://localhost:5173")]
        web_origin: String,

        #[arg(long, env = "COOKIE_SECURE", default_value_t = true)]
        cookie_secure: bool,

        #[arg(
            long,
            env = "MAX_REPLICA_PUSH_BYTES",
            default_value_t = 32 * 1024 * 1024
        )]
        max_replica_push_bytes: usize,

        /// Maximum time a cloud export may spend queued or running.
        #[arg(
            long,
            env = "EXPORT_TTL_SECS",
            value_parser = clap::value_parser!(u32).range(1..),
            default_value_t = ServerConfig::default().export_ttl_secs
        )]
        export_ttl_secs: u32,

        #[command(flatten)]
        s3: S3Args,
    },

    /// Explicitly bind an already-populated legacy S3 bucket to this PostgreSQL database's `cluster_id`.
    BindBucket {
        #[command(flatten)]
        s3: S3Args,
    },

    /// Provision an account and initialize its cloud workspace replica.
    CreateUser {
        #[arg(long)]
        email: String,

        #[arg(long)]
        password: String,

        #[arg(long, default_value_t = server::DEFAULT_QUOTA_BYTES)]
        quota_bytes: i64,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "server=info,axum=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let pg_store = PgStore::connect_and_migrate(&cli.database_url).await?;

    match cli.command {
        Command::CreateUser {
            email,
            password,
            quota_bytes,
        } => {
            let user_id = provision_user(&pg_store, &email, &password, quota_bytes).await?;
            println!("Created user {email} ({user_id}) with quota {quota_bytes} bytes");
        }
        Command::BindBucket { s3: s3_args } => {
            let cluster_id = pg_store.cluster_id();
            let s3 = S3ObjectStore::new(s3_args.into_config());
            bind_storage(&pg_store, &s3, true).await?;
            println!("Bound S3 bucket to PostgreSQL cluster {cluster_id}");
        }
        Command::Serve {
            listen,
            web_origin,
            cookie_secure,
            max_replica_push_bytes,
            export_ttl_secs,
            s3: s3_args,
        } => {
            let cluster_id = pg_store.cluster_id();
            let config = ServerConfig {
                web_origin,
                cookie_secure,
                max_replica_push_bytes,
                export_ttl_secs,
                ..ServerConfig::for_s3_timeout(s3_args.s3_timeout_secs)
            };
            let s3 = S3ObjectStore::new(s3_args.into_config());
            bind_storage(&pg_store, &s3, false).await?;
            let state = AppState::new(config, pg_store, Arc::new(s3));
            let mut workers = spawn_background_workers(Arc::clone(&state));
            workers.push(tokio::spawn(run_export_worker(
                Arc::clone(&state),
                MarkdownZip,
            )));
            workers.push(tokio::spawn(run_export_worker(
                Arc::clone(&state),
                PdfExport,
            )));
            let app = build_router(state);

            let listener = tokio::net::TcpListener::bind(listen).await?;
            tracing::info!(%listen, %cluster_id, "NaiNote server listening");
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown_signal())
                .await?;

            for handle in workers {
                handle.abort();
            }
        }
    }
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutdown signal received");
}
