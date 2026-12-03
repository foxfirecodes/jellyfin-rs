mod api;
mod backup;
mod catalog;
mod files;
mod open_subtitles;
mod process;
mod remux;
mod report;
mod service_keys;
mod stock_import;
mod store;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use std::{
    io::{self, BufRead},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Instant,
};
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(about = "A headless Jellyfin-compatible media server")]
struct Command {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Create a local account. Read the password from standard input.
    AddUser {
        #[arg(long, env = "JELLYFIN_RS_DATA_DIR")]
        data: PathBuf,
        /// Grant server administration privileges.
        #[arg(long)]
        admin: bool,
        username: String,
    },
    /// Restore a Rust backup into a new data directory.
    Restore {
        #[arg(long)]
        archive: PathBuf,
        /// Output directory. Its parent must exist and the directory must be new.
        #[arg(long)]
        data: PathBuf,
    },
    /// Preview or apply user data from a standalone stock Jellyfin 12.4 SQLite snapshot.
    ImportStock {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        data: PathBuf,
        #[arg(long)]
        mapping: PathBuf,
        /// Same Movies root used by serve, when configured through the CLI.
        #[arg(long)]
        movies: Option<PathBuf>,
        /// Same Shows root used by serve, when configured through the CLI.
        #[arg(long)]
        shows: Option<PathBuf>,
        /// Insert absent watch rows into a stopped Rust server. Defaults to a read-only preview.
        #[arg(long)]
        apply: bool,
    },
    /// Index movie and show libraries and serve them.
    Serve {
        #[arg(long, env = "JELLYFIN_RS_DATA_DIR")]
        data: PathBuf,
        #[arg(long)]
        movies: Option<PathBuf>,
        #[arg(long)]
        shows: Option<PathBuf>,
        /// Directory containing an already built Jellyfin Web distribution.
        #[arg(long, env = "JELLYFIN_RS_WEB_DIR")]
        web: Option<PathBuf>,
        /// Enable browser bootstrap for an empty account database.
        #[arg(long, requires = "web")]
        setup: bool,
        /// Directory available to the wizard. Defaults to the supplied Movies and Shows roots.
        #[arg(long, requires = "setup")]
        setup_media_root: Option<PathBuf>,
        /// Existing writable directory for temporary transcodes. Defaults to the data directory.
        #[arg(long, env = "JELLYFIN_RS_TRANSCODE_DIR")]
        transcode_dir: Option<PathBuf>,
        /// Use this VA-API render device for supported HEVC Main10, AV1 and VP9 conversion.
        #[arg(long, value_name = "RENDER_NODE")]
        vaapi_device: Option<PathBuf>,
        /// Allow eligible AV1 SDR sources to encode to AV1 fMP4 HLS on this device.
        #[arg(long, requires = "vaapi_device")]
        allow_av1_encoding: bool,
        /// Add one raw MPEG-TS TCP test feed from a loopback listener to Movies.
        #[arg(long, value_name = "LOOPBACK_ADDR", requires = "movies")]
        live_ts: Option<SocketAddr>,
        #[arg(long, default_value = "127.0.0.1:8096")]
        listen: SocketAddr,
        #[arg(long, default_value = "Jellyfin Rust")]
        name: String,
    },
}

fn main() -> Result<()> {
    match Command::parse().action {
        Action::AddUser {
            data,
            admin,
            username,
        } => {
            let password = io::stdin()
                .lock()
                .lines()
                .next()
                .transpose()?
                .unwrap_or_default();
            store::Store::open(&data)?.add_user(&username, &password, admin)?;
            println!("Created account {username}");
        }
        Action::Restore { archive, data } => {
            backup::restore(&archive, &data)?;
            println!("Restored data directory {}", data.display());
        }
        Action::ImportStock {
            source,
            data,
            mapping,
            movies,
            shows,
            apply,
        } => {
            stock_import::run(
                &source,
                &data,
                &mapping,
                movies.as_deref(),
                shows.as_deref(),
                apply,
            )?;
        }
        Action::Serve {
            data,
            movies,
            shows,
            web,
            setup,
            setup_media_root,
            transcode_dir,
            vaapi_device,
            allow_av1_encoding,
            live_ts,
            listen,
            name,
        } => {
            let started = Instant::now();
            eprintln!("INFO Starting Jellyfin Rust; opening server database");
            ensure!(
                live_ts.is_none_or(|address| address.ip().is_loopback() && address.port() != 0),
                "--live-ts requires a loopback IP and nonzero port"
            );
            let _service_lock = store::lock_service(&data)?;
            let store = Arc::new(store::Store::open(&data)?);
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let data = data.canonicalize()?;
            let tmdb = catalog::Tmdb::configured(&data)?;
            let series_metadata = catalog::SeriesMetadata::configured(&data)?;
            let transcode_dir = match transcode_dir {
                Some(dir) => dir.canonicalize().context("open --transcode-dir")?,
                None => data.clone(),
            };
            let catalog = catalog::Catalog::configured(
                movies.as_deref(),
                shows.as_deref(),
                store.libraries()?,
                &store,
                live_ts,
                tmdb.as_ref(),
            )?;
            let web = web.map(|dir| dir.canonicalize()).transpose()?;
            if let Some(dir) = &web {
                ensure!(
                    dir.join("index.html").is_file(),
                    "--web must contain index.html"
                );
                ensure!(
                    !data.starts_with(dir)
                        && !transcode_dir.starts_with(dir)
                        && catalog.roots().all(|root| !root.starts_with(dir)),
                    "data, transcode and library directories must be outside the public Web directory"
                );
            }
            let bootstrap = api::Setup::configure(
                &store,
                &data,
                setup,
                setup_media_root
                    .map(|root| vec![root])
                    .unwrap_or_else(|| [movies, shows].into_iter().flatten().collect()),
                web.as_deref(),
                &transcode_dir,
            )?;
            let libraries = catalog.libraries().count();
            eprintln!(
                "INFO Configuration loaded libraries={libraries} web={} tmdb={} series_providers={}; checking playback tools",
                web.is_some(),
                tmdb.is_some(),
                series_metadata.available()
            );
            let remux = runtime
                .block_on(remux::Remux::open(
                    &transcode_dir,
                    vaapi_device,
                    allow_av1_encoding,
                    store.clone(),
                    live_ts,
                ))?
                .map(Arc::new);
            ensure!(
                live_ts.is_none() || remux.is_some(),
                "--live-ts requires FFmpeg"
            );
            if remux.is_none() {
                eprintln!("WARN FFmpeg unavailable; playback transcoding is disabled");
            }
            let open_subtitles = open_subtitles::OpenSubtitles::configured()?;
            let state = api::State::new(
                store,
                catalog,
                web,
                name,
                remux.clone(),
                tmdb,
                series_metadata,
            )
            .with_open_subtitles(open_subtitles)
            .with_setup(bootstrap);
            let app = api::router(state.clone());
            runtime.block_on(async {
                let listener = TcpListener::bind(listen)
                    .await
                    .context("bind HTTP server")?;
                let address = listener.local_addr()?;
                eprintln!("INFO Listening address={address} startup_ms={}", started.elapsed().as_millis());
                state.start_catalog();
                if let Some(remux) = &remux {
                    tokio::spawn(remux.clone().reap());
                }
                let stopping_remux = remux.clone();
                let stopping_state = state.clone();
                axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(async move {
                    let signal = shutdown().await;
                    eprintln!("INFO Shutdown requested signal={signal}; stopping scan and playback workers");
                    stopping_state.stop_catalog();
                    if let Some(remux) = stopping_remux {
                        remux.stop_all();
                    }
                })
                .await?;
                state.drain_catalog().await;
                if let Some(remux) = remux {
                    remux.drained().await;
                }
                eprintln!("INFO Shutdown complete");
                Ok::<_, anyhow::Error>(())
            })?;
        }
    }
    Ok(())
}

async fn shutdown() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            return tokio::select! {
                _ = terminate.recv() => "SIGTERM",
                _ = tokio::signal::ctrl_c() => "Ctrl-C",
            };
        }
    }
    let _ = tokio::signal::ctrl_c().await;
    "Ctrl-C"
}
