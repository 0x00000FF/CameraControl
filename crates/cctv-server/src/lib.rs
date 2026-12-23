//! The API server. See docs/ARCHITECTURE.md and docs/API.md.
pub mod api;
pub mod audit;
pub mod auth;
pub mod error;
mod login;
pub mod provision;
pub mod reinstall;
pub mod run;
pub mod util;
pub mod validate;

use anyhow::{Context, Result};
use arc_swap::ArcSwap;
use cctv_core::config::{BootConfig, Settings, system_timezone};
use cctv_store::Store;
use chrono_tz::Tz;
use run::{devices::Devices, hub::Hub, passages, segments, supervisor, systemd};
use std::{
    net::SocketAddr,
    ops::Deref,
    sync::{Arc, atomic::AtomicI64},
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{Notify, Semaphore, mpsc},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

pub struct AppState {
    pub boot: BootConfig,
    pub store: Store,
    pub devices: Arc<dyn Devices>,
    pub attest: Arc<dyn run::evidence::Attest>,
    /// In effect, with their version.
    pub settings: ArcSwap<(Settings, i64)>,
    pub hub: Hub,
    pub supervisor: supervisor::Supervisor,
    pub tracks: run::tracks::Tracks,
    pub passages: mpsc::UnboundedSender<passages::Job>,
    pub auth: auth::Auth,
    pub status: api::status::Cache,
    /// Wakes the hasher and the stamper.
    pub hash: Notify,
    pub stamp: Notify,
    /// Wakes reconciliation.
    pub reconcile: Notify,
    pub started: Instant,
    /// Cancelled when shutdown begins.
    pub stop: CancellationToken,
    pub last_run: AtomicI64,
    /// Decoding pictures takes much memory.
    pub pictures: Semaphore,
    pub sockets: Arc<Semaphore>,
    pub encoders: api::settings::EncoderCache,
    pub backups: run::backup::Backups,
}

#[derive(Clone)]
pub struct App(Arc<AppState>);
impl Deref for App {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.0
    }
}

impl AppState {
    pub fn is_configured(&self) -> bool {
        let s = &self.settings.load().0;
        s.camera.device.is_some() && s.storage.data_dir.is_some()
    }
    pub fn timezone(&self) -> Tz {
        self.settings
            .load()
            .0
            .camera
            .timezone
            .unwrap_or_else(system_timezone)
    }
}

/// Runs until `stop` is cancelled or something makes going on pointless.
pub async fn serve(
    boot: BootConfig,
    devices: Arc<dyn Devices>,
    listener: TcpListener,
    stop: CancellationToken,
) -> Result<()> {
    build(boot, devices, stop)?.run(listener).await
}

/// A server not started yet.
pub struct Server {
    pub app: App,
    segments: mpsc::Receiver<cctv_core::SegmentClosed>,
    passages: mpsc::UnboundedReceiver<passages::Job>,
}

pub fn build(
    boot: BootConfig,
    devices: Arc<dyn Devices>,
    stop: CancellationToken,
) -> Result<Server> {
    let (passages_tx, passages_rx) = mpsc::unbounded_channel();
    let (segments_tx, segments_rx) = mpsc::channel(256);
    let app = App(Arc::new(AppState {
        store: Store::open(&boot)?,
        auth: auth::Auth::new(&boot),
        boot,
        attest: devices.attest()?,
        devices,
        settings: ArcSwap::from_pointee((Settings::default(), 0)),
        hub: Hub::default(),
        supervisor: Default::default(),
        tracks: Default::default(),
        passages: passages_tx,
        status: Default::default(),
        hash: Notify::new(),
        stamp: Notify::new(),
        reconcile: Notify::new(),
        started: Instant::now(),
        stop,
        last_run: AtomicI64::new(0),
        pictures: Semaphore::new(2),
        sockets: Arc::new(Semaphore::new(100)),
        encoders: Default::default(),
        backups: Default::default(),
    }));
    app.supervisor.set_segments(segments_tx);
    Ok(Server {
        app,
        segments: segments_rx,
        passages: passages_rx,
    })
}

impl Server {
    pub async fn run(self, listener: TcpListener) -> Result<()> {
        let Self {
            app,
            segments: segments_rx,
            passages: passages_rx,
        } = self;
        let stop = app.stop.clone();
        let http_stop = stop.clone();
        let service = api::router(app.clone()).into_make_service_with_connect_info::<SocketAddr>();
        let http = tokio::spawn(
            axum::serve(listener, service)
                .with_graceful_shutdown(async move { http_stop.cancelled().await })
                .into_future(),
        );
        tokio::spawn(systemd::watchdog());
        systemd::notify("READY=1");
        tokio::spawn(auth::password::warm_up());

        let result = tokio::select! {
            r = connect(&app) => r,
            () = stop.cancelled() => return Ok(()),
        };
        if let Err(e) = result {
            stop.cancel();
            return Err(e);
        }
        let indexer = tokio::spawn(segments::run(app.clone(), segments_rx));
        let logger = tokio::spawn(passages::run(app.clone(), passages_rx));
        let journal = tokio::spawn(run::journal::run(app.clone()));
        tokio::spawn(run::journal::previews(app.clone()));
        tokio::spawn(run::journal::upkeep(app.clone()));
        tokio::spawn(run::backup::run(app.clone()));
        tokio::spawn(run::evidence::hasher(app.clone()));
        tokio::spawn(run::evidence::stamper(app.clone()));
        tokio::spawn(api::status::broadcast(app.clone()));
        tokio::spawn(api::live::broadcast_motion(app.clone()));
        let flusher = app.clone();
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_secs(3)).await;
                flusher.tracks.flush(&flusher.store).await;
            }
        });
        tokio::spawn(supervisor::run(app.clone()));

        stop.cancelled().await;
        tracing::info!("shutting down");
        systemd::notify("STOPPING=1");
        let began = Instant::now();
        // Recordings first; everything together stays below ten seconds.
        let left = |total: u64| Duration::from_secs(total).saturating_sub(began.elapsed());
        if timeout(left(8), supervisor::shut_down(&app)).await.is_err() {
            tracing::error!(
                "capture did not stop in time; the open recording is repaired at the next start"
            );
        }
        if timeout(left(9), async {
            tokio::join!(indexer, journal, app.tracks.flush(&app.store))
        })
        .await
        .is_err()
        {
            tracing::warn!("not everything was indexed; that is made up for at the next start");
        }
        // The logger holds the app, which holds its sender: it cannot end by
        // itself, but is idle once nothing waits.
        let _ = timeout(left(9).min(Duration::from_millis(500)), http).await;
        logger.abort();
        let _ = timeout(left(10), app.store.close()).await;
        Ok(())
    }
}

/// Waits for the database, then loads what is in it.
async fn connect(app: &App) -> Result<()> {
    let mut told = false;
    loop {
        match prepare(app).await {
            Ok(()) => return Ok(()),
            Err(cctv_store::Error::Unavailable(why)) => {
                if !told {
                    tracing::error!("waiting for the database: {why}");
                    told = true;
                }
                sleep(Duration::from_secs(2)).await;
            }
            Err(e) => return Err(e).context("starting the store"),
        }
    }
}

async fn prepare(app: &App) -> cctv_store::Result<()> {
    app.store.init().await?;
    let (s, version) = app.store.settings().await?;
    app.store.configure(&s);
    app.settings.store(Arc::new((s, version)));
    app.auth.load_device_key(&app.store).await?;
    if !app.store.has_users().await? {
        let t = app.auth.new_setup_token();
        // Straight to the log's stream, so that no filter can hide it.
        eprintln!("\n  First run. Setup token: {t}\n");
    }
    Ok(())
}
