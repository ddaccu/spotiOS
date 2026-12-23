//! Core SpotiOS runtime: manages librespot session, Spirc Connect playback,
//! persistent credentials, configurable audio cache (1..5 GB), Equalizer APO DSP,
//! local Zeroconf pairing server, OAuth PKCE login, and catalog queries.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use librespot_connect::{
    ConnectConfig, LoadContextOptions, LoadRequest, LoadRequestOptions, Options, PlayingTrack,
    Spirc,
};
use librespot_core::{
    authentication::Credentials,
    cache::Cache,
    config::{DeviceType, SessionConfig},
    session::Session,
    SpotifyUri,
};
use librespot_metadata::audio::{AudioItem, UniqueFields};
use librespot_playback::{
    audio_backend::Sink,
    config::{Bitrate, NormalisationType, PlayerConfig, VolumeCtrl},
    mixer::{self, Mixer, MixerConfig, NoOpVolume},
    player::{Player, PlayerEvent},
};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};

use crate::audio_sink::{AudioRingBuffer, IosDspSink};
use crate::catalog::{self, PlaylistSummary, SearchResponse, TrackInfo, TrackPage};
use crate::dsp::{self, DspConfig, SharedDsp};
use crate::pairing::{self, PairingServerHandle};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppSettings {
    pub device_name: String,
    pub bitrate_kbps: u16,
    pub normalisation: bool,
    pub gapless: bool,
    pub autoplay: bool,
    /// Audio cache limit in megabytes (e.g. 512, 1024, 2048, 3072, 4096, 5120). 0 = disabled.
    pub cache_limit_mb: u64,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            device_name: "SpotiOS".to_string(),
            bitrate_kbps: 320,
            normalisation: true,
            gapless: true,
            autoplay: true,
            cache_limit_mb: 2048, // 2 GB default
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedPreset {
    pub id: String,
    pub name: String,
    pub raw_apo_text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Loading,
    Playing,
    Paused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    Context,
    Track,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NowPlayingTrack {
    pub uri: String,
    pub title: String,
    pub artists: String,
    pub album: String,
    pub art_url: Option<String>,
    pub duration_ms: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StateSnapshot {
    pub signed_in: bool,
    pub connected: bool,
    pub connecting: bool,
    pub username: String,
    pub pairing_active: bool,
    pub pairing_port: u16,
    pub oauth_url: Option<String>,
    pub playback: PlaybackStatus,
    pub track: Option<NowPlayingTrack>,
    pub position_ms: u32,
    pub duration_ms: u32,
    pub volume: u16,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub error: Option<String>,
    pub cache_used_bytes: u64,
    pub settings: AppSettings,
    pub dsp: DspConfig,
    pub presets: Vec<SavedPreset>,
}

struct LivePlayback {
    position_ms: u32,
    position_at: Option<Instant>,
    duration_ms: u32,
    playback: PlaybackStatus,
    track: Option<NowPlayingTrack>,
    volume: u16,
    shuffle: bool,
    repeat: RepeatMode,
    connected: bool,
    connecting: bool,
    username: String,
    error: Option<String>,
}

impl Default for LivePlayback {
    fn default() -> Self {
        Self {
            position_ms: 0,
            position_at: None,
            duration_ms: 0,
            playback: PlaybackStatus::Stopped,
            track: None,
            volume: 65535,
            shuffle: false,
            repeat: RepeatMode::Off,
            connected: false,
            connecting: false,
            username: String::new(),
            error: None,
        }
    }
}

impl LivePlayback {
    fn interpolated_position_ms(&self) -> u32 {
        match (self.playback, self.position_at) {
            (PlaybackStatus::Playing, Some(at)) => {
                let elapsed = at.elapsed().as_millis() as u32;
                let limit = self.duration_ms.max(self.position_ms);
                self.position_ms.saturating_add(elapsed).min(limit)
            }
            _ => self.position_ms,
        }
    }
}

struct ActiveSession {
    session: Session,
    player: Arc<Player>,
    spirc: Arc<Spirc>,
    mixer: Arc<dyn Mixer>,
    shutdown_flag: Arc<std::sync::atomic::AtomicBool>,
}

impl ActiveSession {
    fn shutdown(&self) {
        self.shutdown_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.spirc.shutdown();
        self.player.stop();
        self.session.shutdown();
    }
}

pub struct SpotiCoreEngine {
    rt: Runtime,
    data_dir: PathBuf,
    http: reqwest::Client,
    ring: Arc<AudioRingBuffer>,
    shared_dsp: SharedDsp,
    live: Arc<Mutex<LivePlayback>>,
    settings: Arc<Mutex<AppSettings>>,
    presets: Arc<Mutex<Vec<SavedPreset>>>,
    active: Arc<Mutex<Option<ActiveSession>>>,
    pairing_handle: Arc<Mutex<Option<PairingServerHandle>>>,
    oauth_cancel: Arc<Mutex<Option<watch::Sender<bool>>>>,
    oauth_url: Arc<Mutex<Option<String>>>,
    cache_used_bytes: Arc<std::sync::atomic::AtomicU64>,
}

impl SpotiCoreEngine {
    pub fn new(data_dir: PathBuf) -> Result<Arc<Self>> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        std::fs::create_dir_all(&data_dir).context("failed to create app data directory")?;

        let settings = load_json::<AppSettings>(&data_dir.join("settings.json"))
            .unwrap_or_default();
        let dsp_cfg = load_json::<DspConfig>(&data_dir.join("dsp.json"))
            .unwrap_or_default();
        let presets = load_json::<Vec<SavedPreset>>(&data_dir.join("presets.json"))
            .unwrap_or_else(default_presets);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()
            .context("failed to start Tokio runtime")?;

        let http = reqwest::Client::builder()
            .user_agent("SpotiOS/0.1")
            .timeout(Duration::from_secs(20))
            .build()
            .context("failed to build HTTP client")?;

        let cache_bytes = dir_size_bytes(&data_dir.join("audio_cache"));

        let engine = Arc::new(Self {
            rt,
            data_dir,
            http,
            ring: AudioRingBuffer::new(),
            shared_dsp: SharedDsp::new(dsp_cfg),
            live: Arc::new(Mutex::new(LivePlayback::default())),
            settings: Arc::new(Mutex::new(settings)),
            presets: Arc::new(Mutex::new(presets)),
            active: Arc::new(Mutex::new(None)),
            pairing_handle: Arc::new(Mutex::new(None)),
            oauth_cancel: Arc::new(Mutex::new(None)),
            oauth_url: Arc::new(Mutex::new(None)),
            cache_used_bytes: Arc::new(std::sync::atomic::AtomicU64::new(cache_bytes)),
        });

        // Auto-connect immediately if reusable credentials are already saved
        if let Some(creds) = engine.load_credentials() {
            engine.spawn_connect(creds);
        }

        Ok(engine)
    }

    pub fn ring(&self) -> &Arc<AudioRingBuffer> {
        &self.ring
    }

    pub fn shared_dsp(&self) -> &SharedDsp {
        &self.shared_dsp
    }

    fn credentials_path(&self) -> PathBuf {
        self.data_dir.join("credentials.json")
    }

    fn audio_cache_dir(&self) -> PathBuf {
        self.data_dir.join("audio_cache")
    }

    fn volume_dir(&self) -> PathBuf {
        self.data_dir.join("volume")
    }

    fn device_id(&self) -> String {
        let name = self
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .device_name
            .clone();
        let digest = Sha1::digest(format!("spotios-ios-{name}").as_bytes());
        let mut out = String::with_capacity(40);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    fn load_credentials(&self) -> Option<Credentials> {
        load_json::<Credentials>(&self.credentials_path())
    }

    fn save_credentials(&self, creds: &Credentials) {
        save_json(&self.credentials_path(), creds);
    }

    fn refresh_cache_size(&self) {
        let size = dir_size_bytes(&self.audio_cache_dir());
        self.cache_used_bytes
            .store(size, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn state_snapshot(&self) -> StateSnapshot {
        let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        let settings = self.settings.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let presets = self.presets.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let pairing = self.pairing_handle.lock().unwrap_or_else(|p| p.into_inner());
        let oauth_url = self.oauth_url.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let signed_in = self.credentials_path().exists() || live.connected;

        StateSnapshot {
            signed_in,
            connected: live.connected,
            connecting: live.connecting,
            username: live.username.clone(),
            pairing_active: pairing.is_some(),
            pairing_port: pairing.as_ref().map(|h| h.port).unwrap_or(0),
            oauth_url,
            playback: live.playback,
            track: live.track.clone(),
            position_ms: live.interpolated_position_ms(),
            duration_ms: live.duration_ms,
            volume: live.volume,
            shuffle: live.shuffle,
            repeat: live.repeat,
            error: live.error.clone(),
            cache_used_bytes: self
                .cache_used_bytes
                .load(std::sync::atomic::Ordering::Relaxed),
            settings,
            dsp: self.shared_dsp.get(),
            presets,
        }
    }

    /// Starts the local Spotify Connect Zeroconf HTTP pairing server and returns its TCP port.
    pub fn start_pairing(self: &Arc<Self>) -> Result<u16> {
        self.stop_pairing();
        let device_id = self.device_id();
        let device_name = self
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .device_name
            .clone();

        let (cred_tx, mut cred_rx) = mpsc::unbounded_channel::<Credentials>();
        let handle = self
            .rt
            .block_on(pairing::start_zeroconf_pairing_server(
                device_id,
                device_name,
                cred_tx,
            ))?;
        let port = handle.port;
        *self.pairing_handle.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle);

        let eng = Arc::clone(self);
        self.rt.spawn(async move {
            if let Some(creds) = cred_rx.recv().await {
                eng.stop_pairing();
                eng.save_credentials(&creds);
                if let Err(err) = eng.connect_with_credentials(creds).await {
                    let mut live = eng.live.lock().unwrap_or_else(|p| p.into_inner());
                    live.error = Some(format!("{err:#}"));
                    live.connecting = false;
                    live.connected = false;
                }
            }
        });

        Ok(port)
    }

    pub fn stop_pairing(&self) {
        if let Some(handle) = self
            .pairing_handle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            handle.stop();
        }
    }

    /// Starts one-tap Safari OAuth2 PKCE login and returns the authorization URL.
    pub fn start_oauth(self: &Arc<Self>) -> Result<String> {
        self.cancel_oauth();
        // `TcpListener::from_std` requires an active Tokio runtime context;
        // FFI calls arrive from Swift's GCD queue, so enter our runtime explicitly.
        let _rt_guard = self.rt.enter();
        let start = pairing::begin_playback_oauth()?;
        let url = start.auth_url.clone();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        *self.oauth_cancel.lock().unwrap_or_else(|p| p.into_inner()) = Some(cancel_tx);
        *self.oauth_url.lock().unwrap_or_else(|p| p.into_inner()) = Some(url.clone());

        let eng = Arc::clone(self);
        self.rt.spawn(async move {
            let res = pairing::complete_playback_oauth(start, &eng.http, cancel_rx).await;
            *eng.oauth_url.lock().unwrap_or_else(|p| p.into_inner()) = None;
            *eng.oauth_cancel.lock().unwrap_or_else(|p| p.into_inner()) = None;
            match res {
                Ok(access_token) => {
                    let creds = Credentials::with_access_token(access_token);
                    if let Err(err) = eng.connect_with_credentials(creds).await {
                        let mut live = eng.live.lock().unwrap_or_else(|p| p.into_inner());
                        live.error = Some(format!("{err:#}"));
                        live.connecting = false;
                        live.connected = false;
                    }
                }
                Err(err) => {
                    let msg = err.to_string();
                    if !msg.contains("cancelled") {
                        let mut live = eng.live.lock().unwrap_or_else(|p| p.into_inner());
                        live.error = Some(msg);
                    }
                }
            }
        });

        Ok(url)
    }

    pub fn cancel_oauth(&self) {
        if let Some(tx) = self
            .oauth_cancel
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = tx.send(true);
        }
        *self.oauth_url.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    pub fn sign_out(&self) {
        self.stop_pairing();
        self.cancel_oauth();
        if let Some(active) = self.active.lock().unwrap_or_else(|p| p.into_inner()).take() {
            active.shutdown();
        }
        self.ring.clear();
        let _ = std::fs::remove_file(self.credentials_path());
        *self.live.lock().unwrap_or_else(|p| p.into_inner()) = LivePlayback::default();
    }

    pub fn reconnect(self: &Arc<Self>) -> Result<()> {
        let Some(creds) = self.load_credentials() else {
            bail!("Not signed in");
        };
        self.spawn_connect(creds);
        Ok(())
    }

    fn spawn_connect(self: &Arc<Self>, credentials: Credentials) {
        let eng = Arc::clone(self);
        self.rt.spawn(async move {
            if let Err(err) = eng.connect_with_credentials(credentials).await {
                let mut live = eng.live.lock().unwrap_or_else(|p| p.into_inner());
                live.error = Some(format!("{err:#}"));
                live.connecting = false;
                live.connected = false;
            }
        });
    }

    async fn connect_with_credentials(self: &Arc<Self>, credentials: Credentials) -> Result<()> {
        {
            let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
            live.connecting = true;
            live.error = None;
        }

        // Clean up any previous session
        if let Some(prev) = self.active.lock().unwrap_or_else(|p| p.into_inner()).take() {
            prev.shutdown();
        }

        let settings = self.settings.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let device_id = self.device_id();

        let _ = std::fs::create_dir_all(self.volume_dir());
        let (audio_cache_dir, audio_cache_limit) = if settings.cache_limit_mb > 0 {
            let dir = self.audio_cache_dir();
            let _ = std::fs::create_dir_all(&dir);
            (Some(dir), Some(settings.cache_limit_mb * 1024 * 1024))
        } else {
            (None, None)
        };

        let cache = Cache::new(
            None,
            Some(self.volume_dir().as_path()),
            audio_cache_dir.as_deref(),
            audio_cache_limit,
        )
        .map(Cache::with_memory_credentials)
        .context("failed to open librespot cache")?;

        let session_config = SessionConfig {
            client_id: pairing::PLAYBACK_CLIENT_ID.to_string(),
            device_id: device_id.clone(),
            autoplay: Some(settings.autoplay),
            ..SessionConfig::default()
        };
        let session = Session::new(session_config, Some(cache));

        let bitrate = match settings.bitrate_kbps {
            96 => Bitrate::Bitrate96,
            160 => Bitrate::Bitrate160,
            _ => Bitrate::Bitrate320,
        };
        let player_config = PlayerConfig {
            bitrate,
            gapless: settings.gapless,
            normalisation: settings.normalisation,
            normalisation_type: NormalisationType::Auto,
            position_update_interval: Some(Duration::from_secs(1)),
            ..PlayerConfig::default()
        };

        let mixer_builder =
            mixer::find(Some("softvol")).ok_or_else(|| anyhow!("softvol mixer missing"))?;
        let mixer = mixer_builder(MixerConfig {
            volume_ctrl: VolumeCtrl::Cubic(VolumeCtrl::DEFAULT_DB_RANGE),
            ..MixerConfig::default()
        })
        .context("failed to create softvol mixer")?;
        mixer.set_volume(65535);

        let ring_for_sink = Arc::clone(&self.ring);
        let dsp_for_sink = self.shared_dsp.clone();
        let volume_getter = mixer.get_soft_volume();
        let sink_builder = Box::new(move || {
            Box::new(IosDspSink::new(
                Arc::clone(&ring_for_sink),
                dsp_for_sink.clone(),
                volume_getter,
            )) as Box<dyn Sink>
        });

        let player = Player::new(
            player_config,
            session.clone(),
            Box::new(NoOpVolume),
            sink_builder,
        );
        let mut events = player.get_player_event_channel();

        let connect_config = ConnectConfig {
            name: settings.device_name.clone(),
            device_type: DeviceType::Smartphone,
            initial_volume: 65535,
            disable_volume: false,
            volume_steps: 64,
            ..ConnectConfig::default()
        };

        let (spirc, spirc_task) = tokio::time::timeout(
            Duration::from_secs(25),
            Spirc::new(
                connect_config,
                session.clone(),
                credentials,
                Arc::clone(&player),
                Arc::clone(&mixer),
            ),
        )
        .await
        .map_err(|_| anyhow!("Таймаут подключения к Spotify (25с). Проверьте интернет или VPN."))?
        .map_err(|e| anyhow!("Spirc connect failed: {e:#}"))?;

        // Persist the reusable credentials returned by Spotify (crucial when logging in via OAuth access_token!)
        if let Some(reusable) = session.cache().and_then(|c| c.credentials()) {
            self.save_credentials(&reusable);
        }

        let username = session.username();
        {
            let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
            live.connected = true;
            live.connecting = false;
            live.username = username;
            live.error = None;
        }

        let shutdown_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let active = ActiveSession {
            session,
            player,
            spirc: Arc::new(spirc),
            mixer,
            shutdown_flag: Arc::clone(&shutdown_flag),
        };
        *self.active.lock().unwrap_or_else(|p| p.into_inner()) = Some(active);

        // Spawn player event listener
        let live_ev = Arc::clone(&self.live);
        let ring_ev = Arc::clone(&self.ring);
        let eng_cache = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                match event {
                    PlayerEvent::Playing { position_ms, .. } => {
                        ring_ev.set_paused(false);
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.playback = PlaybackStatus::Playing;
                        l.position_ms = position_ms;
                        l.position_at = Some(Instant::now());
                        l.error = None;
                    }
                    PlayerEvent::Paused { position_ms, .. } => {
                        ring_ev.set_paused(true);
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.playback = PlaybackStatus::Paused;
                        l.position_ms = position_ms;
                        l.position_at = None;
                    }
                    PlayerEvent::Stopped { .. } => {
                        ring_ev.clear();
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.playback = PlaybackStatus::Stopped;
                        l.position_ms = 0;
                        l.position_at = None;
                    }
                    PlayerEvent::Loading { position_ms, .. } => {
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        if l.playback == PlaybackStatus::Stopped {
                            l.playback = PlaybackStatus::Loading;
                        }
                        l.position_ms = position_ms;
                        l.position_at = None;
                    }
                    PlayerEvent::Seeked { position_ms, .. } => {
                        ring_ev.clear();
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.position_ms = position_ms;
                        if l.playback == PlaybackStatus::Playing {
                            l.position_at = Some(Instant::now());
                        }
                    }
                    PlayerEvent::PositionCorrection { position_ms, .. }
                    | PlayerEvent::PositionChanged { position_ms, .. } => {
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.position_ms = position_ms;
                        if l.playback == PlaybackStatus::Playing {
                            l.position_at = Some(Instant::now());
                        }
                    }
                    PlayerEvent::TrackChanged { audio_item } => {
                        let track = now_playing_from_audio_item(&audio_item);
                        let dur = track.duration_ms;
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.track = Some(track);
                        l.duration_ms = dur;
                        l.error = None;
                        eng_cache.refresh_cache_size();
                    }
                    PlayerEvent::VolumeChanged { volume } => {
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.volume = volume;
                    }
                    PlayerEvent::ShuffleChanged { shuffle } => {
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.shuffle = shuffle;
                    }
                    PlayerEvent::RepeatChanged { context, track } => {
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.repeat = if track {
                            RepeatMode::Track
                        } else if context {
                            RepeatMode::Context
                        } else {
                            RepeatMode::Off
                        };
                    }
                    PlayerEvent::AudioKeyUnavailable { .. } => {
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.error = Some("Spotify временно отклонил ключ трека, попробуйте снова".into());
                    }
                    PlayerEvent::Unavailable { track_id, .. } => {
                        let mut l = live_ev.lock().unwrap_or_else(|p| p.into_inner());
                        l.error = Some(format!("Трек недоступен: {}", track_id.to_uri()));
                    }
                    _ => {}
                }
            }
        });

        // Watch spirc task and auto-reconnect if network drops (e.g. Wi-Fi -> 4G/5G handoff!)
        let eng_reconnect = Arc::clone(self);
        tokio::spawn(async move {
            spirc_task.await;
            if shutdown_flag.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            {
                let mut live = eng_reconnect.live.lock().unwrap_or_else(|p| p.into_inner());
                live.connected = false;
            }
            // Wait briefly and schedule auto-reconnect with saved reusable credentials
            tokio::time::sleep(Duration::from_secs(3)).await;
            if let Some(saved) = eng_reconnect.load_credentials() {
                eng_reconnect.spawn_connect(saved);
            }
        });

        Ok(())
    }

    fn current_session(&self) -> Result<Session> {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|a| a.session.clone())
            .ok_or_else(|| anyhow!("Not connected to Spotify"))
    }

    fn with_spirc<F>(&self, f: F) -> Result<()>
    where
        F: FnOnce(&ActiveSession) -> Result<()>,
    {
        let guard = self.active.lock().unwrap_or_else(|p| p.into_inner());
        let active = guard
            .as_ref()
            .ok_or_else(|| anyhow!("Not connected to Spotify"))?;
        f(active)
    }

    pub fn play_context(
        &self,
        context_uri: String,
        offset_uri: Option<String>,
        shuffle: Option<bool>,
    ) -> Result<()> {
        self.ring.clear();
        self.with_spirc(|a| {
            let repeat = self.live.lock().unwrap_or_else(|p| p.into_inner()).repeat;
            let options = LoadRequestOptions {
                start_playing: true,
                seek_to: 0,
                playing_track: offset_uri.map(PlayingTrack::Uri),
                context_options: Some(LoadContextOptions::Options(Options {
                    shuffle: shuffle.unwrap_or(false),
                    repeat: repeat == RepeatMode::Context,
                    repeat_track: repeat == RepeatMode::Track,
                })),
            };
            let req = LoadRequest::from_context_uri(context_uri, options);
            a.spirc.activate()?;
            a.spirc.load(req)?;
            Ok(())
        })
    }

    pub fn play_tracks(&self, uris: Vec<String>, offset_index: Option<u32>, shuffle: Option<bool>) -> Result<()> {
        if uris.is_empty() {
            bail!("no tracks provided");
        }
        self.ring.clear();
        self.with_spirc(|a| {
            let repeat = self.live.lock().unwrap_or_else(|p| p.into_inner()).repeat;
            let options = LoadRequestOptions {
                start_playing: true,
                seek_to: 0,
                playing_track: offset_index.map(PlayingTrack::Index),
                context_options: Some(LoadContextOptions::Options(Options {
                    shuffle: shuffle.unwrap_or(false),
                    repeat: repeat == RepeatMode::Context,
                    repeat_track: repeat == RepeatMode::Track,
                })),
            };
            let req = LoadRequest::from_tracks(uris, options);
            a.spirc.activate()?;
            a.spirc.load(req)?;
            Ok(())
        })
    }

    pub fn toggle_play_pause(&self) -> Result<()> {
        self.with_spirc(|a| {
            a.spirc.play_pause()?;
            Ok(())
        })
    }

    pub fn play(&self) -> Result<()> {
        self.with_spirc(|a| {
            a.spirc.play()?;
            Ok(())
        })
    }

    pub fn pause(&self) -> Result<()> {
        self.with_spirc(|a| {
            a.spirc.pause()?;
            Ok(())
        })
    }

    pub fn next_track(&self) -> Result<()> {
        self.ring.clear();
        self.with_spirc(|a| {
            a.spirc.next()?;
            Ok(())
        })
    }

    pub fn prev_track(&self) -> Result<()> {
        self.ring.clear();
        self.with_spirc(|a| {
            a.spirc.prev()?;
            Ok(())
        })
    }

    pub fn seek_ms(&self, position_ms: u32) -> Result<()> {
        self.ring.clear();
        self.with_spirc(|a| {
            a.spirc.set_position_ms(position_ms)?;
            Ok(())
        })
    }

    pub fn set_shuffle(&self, enabled: bool) -> Result<()> {
        self.with_spirc(|a| {
            a.spirc.shuffle(enabled)?;
            Ok(())
        })
    }

    pub fn set_repeat(&self, mode: RepeatMode) -> Result<()> {
        self.with_spirc(|a| {
            match mode {
                RepeatMode::Off => {
                    a.spirc.repeat_track(false)?;
                    a.spirc.repeat(false)?;
                }
                RepeatMode::Context => {
                    a.spirc.repeat_track(false)?;
                    a.spirc.repeat(true)?;
                }
                RepeatMode::Track => {
                    a.spirc.repeat(false)?;
                    a.spirc.repeat_track(true)?;
                }
            }
            Ok(())
        })
    }

    pub fn set_volume(&self, volume: u16) -> Result<()> {
        self.with_spirc(|a| {
            a.mixer.set_volume(volume);
            a.spirc.set_volume(volume)?;
            Ok(())
        })
    }

    pub fn add_to_queue(&self, uri: String) -> Result<()> {
        self.with_spirc(|a| {
            a.spirc.add_to_queue(SpotifyUri::from_uri(&uri)?)?;
            Ok(())
        })
    }

    pub fn transfer_here(&self) -> Result<()> {
        self.with_spirc(|a| {
            a.spirc.transfer(None)?;
            Ok(())
        })
    }

    // --- DSP & Presets ---

    pub fn set_dsp_config(&self, config: DspConfig) {
        save_json(&self.data_dir.join("dsp.json"), &config);
        self.shared_dsp.set(config);
    }

    pub fn apply_apo_text(&self, name: Option<String>, raw_text: String) -> dsp::ApoParseResult {
        let parsed = dsp::parse_equalizer_apo(&raw_text);
        let mut current = self.shared_dsp.get();
        current.preamp_db = parsed.preamp_db;
        current.bands = parsed.bands.clone();
        if let Some(swap) = parsed.swap_channels_directive {
            current.swap_channels = swap;
        }
        current.active_preset_name = name;
        current.raw_apo_text = raw_text;
        self.set_dsp_config(current);
        parsed
    }

    pub fn save_preset(&self, id: String, name: String, raw_apo_text: String) {
        let mut presets = self.presets.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = presets.iter_mut().find(|p| p.id == id) {
            existing.name = name;
            existing.raw_apo_text = raw_apo_text;
        } else {
            presets.push(SavedPreset {
                id,
                name,
                raw_apo_text,
            });
        }
        save_json(&self.data_dir.join("presets.json"), &*presets);
    }

    pub fn delete_preset(&self, id: &str) {
        let mut presets = self.presets.lock().unwrap_or_else(|p| p.into_inner());
        presets.retain(|p| p.id != id);
        save_json(&self.data_dir.join("presets.json"), &*presets);
    }

    // --- Settings & Cache ---

    pub fn update_settings(self: &Arc<Self>, new_settings: AppSettings) {
        save_json(&self.data_dir.join("settings.json"), &new_settings);
        *self.settings.lock().unwrap_or_else(|p| p.into_inner()) = new_settings;
        // Reconnect cleanly so new bitrate / cache limit / normalisation take effect
        if let Some(creds) = self.load_credentials() {
            let eng = Arc::clone(self);
            self.rt.spawn(async move {
                let _ = eng.connect_with_credentials(creds).await;
            });
        }
    }

    pub fn clear_audio_cache(&self) -> u64 {
        let dir = self.audio_cache_dir();
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::create_dir_all(&dir);
        }
        self.refresh_cache_size();
        self.cache_used_bytes
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    // --- Catalog reads ---

    pub fn fetch_library_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        let session = self.current_session()?;
        self.rt
            .block_on(catalog::fetch_library_playlists(&session))
    }

    pub fn fetch_liked_songs(&self, offset: u32, limit: u32) -> Result<TrackPage> {
        let session = self.current_session()?;
        self.rt
            .block_on(catalog::fetch_liked_songs(&session, offset, limit))
    }

    pub fn fetch_playlist_tracks(
        &self,
        playlist_id: &str,
        offset: u32,
        limit: u32,
    ) -> Result<TrackPage> {
        let session = self.current_session()?;
        self.rt
            .block_on(catalog::fetch_playlist_tracks(&session, playlist_id, offset, limit))
    }

    pub fn fetch_album_tracks(&self, album_id: &str) -> Result<Vec<TrackInfo>> {
        let session = self.current_session()?;
        self.rt
            .block_on(catalog::fetch_album_tracks(&session, album_id))
    }

    pub fn search(&self, query: &str) -> Result<SearchResponse> {
        let session = self.current_session()?;
        self.rt
            .block_on(catalog::search_catalog(&session, &self.http, query))
    }
}

fn now_playing_from_audio_item(item: &AudioItem) -> NowPlayingTrack {
    let (artists, album) = match &item.unique_fields {
        UniqueFields::Track { artists, album, .. } => (
            artists
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            album.clone(),
        ),
        UniqueFields::Episode { show_name, .. } => (show_name.clone(), show_name.clone()),
        UniqueFields::Local { artists, album, .. } => (
            artists.clone().unwrap_or_default(),
            album.clone().unwrap_or_default(),
        ),
    };
    let art_url = item
        .covers
        .iter()
        .max_by_key(|c| c.width)
        .map(|c| c.url.clone());
    NowPlayingTrack {
        uri: item.uri.clone(),
        title: item.name.clone(),
        artists,
        album,
        art_url,
        duration_ms: item.duration_ms,
    }
}

fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_json<T: Serialize>(path: &Path, value: &T) {
    if let Ok(text) = serde_json::to_string_pretty(value) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size_bytes(&p));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

fn default_presets() -> Vec<SavedPreset> {
    vec![
        SavedPreset {
            id: "flat".into(),
            name: "Flat (Без обработки)".into(),
            raw_apo_text: "Preamp: 0.0 dB\n".into(),
        },
        SavedPreset {
            id: "harman-bass".into(),
            name: "Harman Bass Boost".into(),
            raw_apo_text: concat!(
                "Preamp: -4.5 dB\n",
                "Filter 1: ON LSC Fc 105 Hz Gain 4.5 dB Q 0.71\n",
                "Filter 2: ON PK Fc 250 Hz Gain -1.5 dB Q 1.20\n",
                "Filter 3: ON HSC Fc 8000 Hz Gain 1.5 dB Q 0.71\n",
            )
            .into(),
        },
        SavedPreset {
            id: "vocal-clarity".into(),
            name: "Vocal & Detail".into(),
            raw_apo_text: concat!(
                "Preamp: -3.0 dB\n",
                "Filter 1: ON PK Fc 180 Hz Gain -2.0 dB Q 1.00\n",
                "Filter 2: ON PK Fc 2800 Hz Gain 2.8 dB Q 1.41\n",
                "Filter 3: ON HSC Fc 10000 Hz Gain 2.0 dB Q 0.71\n",
            )
            .into(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_oauth_and_pairing_work_from_non_tokio_ffi_thread() {
        let dir = std::env::temp_dir().join(format!("spotios-test-{}", std::process::id()));
        let eng = SpotiCoreEngine::new(dir.clone()).expect("engine init");

        // Simulate Swift GCD ffiQueue (plain OS thread, not inside Tokio)
        let eng_clone = Arc::clone(&eng);
        let handle = std::thread::spawn(move || {
            let url = eng_clone.start_oauth().expect("start_oauth should not panic");
            assert!(url.starts_with("https://accounts.spotify.com/authorize?"));
            eng_clone.cancel_oauth();

            let port = eng_clone.start_pairing().expect("start_pairing should succeed");
            assert!(port > 0);
            eng_clone.stop_pairing();
        });
        handle.join().expect("FFI thread must not panic");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
