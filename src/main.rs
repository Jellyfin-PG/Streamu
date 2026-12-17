mod capture;
mod config;
mod control;
mod input;
mod instance;
mod protocol;
mod webrtc_peer;

use anyhow::Result;
use clap::{Parser, Subcommand};
use config::StreamuConfig;
use instance::InstanceManager;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::info;

#[derive(Parser)]
#[command(
    name = "streamu",
    version,
    about = "Multi-instance native app streaming host for JellyEmu"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the Streamu host daemon and connect to JellyEmu
    Run {
        #[arg(short, long, default_value = "streamu.toml")]
        config: PathBuf,
    },
    /// Detect and print available hardware video encoders on this machine
    ListEncoders,
}

#[tokio::main]
async fn main() -> Result<()> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "streamu=info".into()),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::ListEncoders => {
            let encoders = capture::detect_available_encoders();
            println!("Available encoders: {}", encoders.join(", "));
        }
        Commands::Run { config } => {
            let cfg = StreamuConfig::load(&config)?;
            info!(
                host_id = %cfg.host.id,
                name = %cfg.host.name,
                max_instances = cfg.host.max_instances,
                "Starting Streamu host daemon"
            );
            let manager = Arc::new(InstanceManager::new(cfg.clone()));
            control::run_control_loop(cfg, manager).await;
        }
    }

    Ok(())
}
