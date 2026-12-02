mod api;
mod catalog;
mod files;
mod remux;
mod store;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use std::{
    io::{self, BufRead},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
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
        Action::Serve {
            data,
            movies,
            shows,
            web,
            transcode_dir,
            vaapi_device,
            allow_av1_encoding,
            live_ts,
            listen,
            name,
        } => {
            ensure!(
                live_ts.is_none_or(|address| address.ip().is_loopback() && address.port() != 0),
                "--live-ts requires a loopback IP and nonzero port"
            );
            let store = Arc::new(store::Store::open(&data)?);
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let data = data.canonicalize()?;
            let tmdb = catalog::Tmdb::configured(&data)?;
            let transcode_dir = match transcode_dir {
                Some(dir) => dir.canonicalize().context("open --transcode-dir")?,
                None => data.clone(),
            };
            let remux = remux::Remux::open(
                &transcode_dir,
                vaapi_device,
                allow_av1_encoding,
                store.clone(),
                live_ts,
            )?
            .map(Arc::new);
            let mut catalog = runtime.block_on(catalog::Catalog::scan(
                movies.as_deref(),
                shows.as_deref(),
                store.libraries()?,
                &store.server_id,
                remux.as_deref(),
                tmdb.as_ref(),
            ))?;
            if let Some(address) = live_ts {
                ensure!(remux.is_some(), "--live-ts requires FFmpeg");
                runtime.block_on(catalog.add_live_feed(
                    address,
                    movies.as_deref().expect("live feed requires --movies"),
                ))?;
            }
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
            eprintln!("Indexed {} library item(s)", catalog.items.len());
            let state = api::State::new(store, catalog, web, name, remux.clone(), tmdb);
            let app = api::router(state.clone());
            runtime.block_on(async {
                let listener = TcpListener::bind(listen)
                    .await
                    .context("bind HTTP server")?;
                eprintln!("Listening on http://{}", listener.local_addr()?);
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
                    shutdown().await;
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
                Ok::<_, anyhow::Error>(())
            })?;
        }
    }
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
