//! C-FFI entry points linking `spotios_core` (Rust) to SwiftUI / CoreAudio on iOS.

pub mod audio_sink;
pub mod catalog;
pub mod dsp;
pub mod engine;
pub mod pairing;

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_float};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use crate::dsp::{DspConfig, DEFAULT_SAMPLE_RATE};
use crate::engine::{AppSettings, RepeatMode, SpotiCoreEngine};

static ENGINE: OnceLock<Arc<SpotiCoreEngine>> = OnceLock::new();

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum FfiCommand {
    StartPairing,
    StopPairing,
    #[serde(rename = "start_oauth")]
    StartOAuth,
    #[serde(rename = "cancel_oauth")]
    CancelOAuth,
    SignOut,
    Reconnect,
    TogglePlayPause,
    Play,
    Pause,
    Next,
    Prev,
    Seek {
        position_ms: u32,
    },
    SetShuffle {
        enabled: bool,
    },
    SetRepeat {
        mode: RepeatMode,
    },
    SetVolume {
        volume: u16,
    },
    PlayContext {
        context_uri: String,
        offset_uri: Option<String>,
        shuffle: Option<bool>,
    },
    PlayTracks {
        uris: Vec<String>,
        offset_index: Option<u32>,
        shuffle: Option<bool>,
    },
    AddToQueue {
        uri: String,
    },
    TransferHere,
    SetDspConfig {
        config: DspConfig,
    },
    ApplyApoText {
        name: Option<String>,
        raw_text: String,
    },
    FormatApoText,
    SavePreset {
        id: String,
        name: String,
        raw_apo_text: String,
    },
    DeletePreset {
        id: String,
    },
    UpdateSettings {
        settings: AppSettings,
    },
    ClearCache,
    FetchPlaylists,
    FetchLikedSongs {
        offset: u32,
        limit: u32,
    },
    FetchPlaylistTracks {
        playlist_id: String,
        offset: u32,
        limit: u32,
    },
    FetchAlbumTracks {
        album_id: String,
    },
    Search {
        query: String,
    },
}

#[derive(Serialize)]
struct FfiReply<T: Serialize> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn reply_ok<T: Serialize>(data: T) -> *mut c_char {
    let json = serde_json::to_string(&FfiReply {
        ok: true,
        data: Some(data),
        error: None,
    })
    .unwrap_or_else(|_| r#"{"ok":false,"error":"serialization error"}"#.into());
    to_c_string(json)
}

fn reply_err(err: impl ToString) -> *mut c_char {
    let json = serde_json::to_string(&FfiReply::<serde_json::Value> {
        ok: false,
        data: None,
        error: Some(err.to_string()),
    })
    .unwrap_or_else(|_| r#"{"ok":false,"error":"error"}"#.into());
    to_c_string(json)
}

fn to_c_string(s: String) -> *mut c_char {
    CString::new(s)
        .unwrap_or_else(|_| CString::new("{}").unwrap())
        .into_raw()
}

/// Initializes the SpotiOS Rust core with the iOS Application Support directory.
#[no_mangle]
pub unsafe extern "C" fn spotios_init(data_dir_cstr: *const c_char) -> *mut c_char {
    if data_dir_cstr.is_null() {
        return reply_err("data_dir is null");
    }
    let Ok(dir_str) = CStr::from_ptr(data_dir_cstr).to_str() else {
        return reply_err("invalid UTF-8 data_dir");
    };
    if ENGINE.get().is_some() {
        return reply_ok(true);
    }
    match SpotiCoreEngine::new(PathBuf::from(dir_str)) {
        Ok(eng) => {
            let _ = ENGINE.set(eng);
            reply_ok(true)
        }
        Err(err) => reply_err(err),
    }
}

/// Returns the current engine state snapshot as JSON.
#[no_mangle]
pub unsafe extern "C" fn spotios_get_state() -> *mut c_char {
    let Some(eng) = ENGINE.get() else {
        return reply_err("engine not initialized");
    };
    reply_ok(eng.state_snapshot())
}

/// Executes a JSON command on the Rust core and returns a JSON reply.
#[no_mangle]
pub unsafe extern "C" fn spotios_command(json_cstr: *const c_char) -> *mut c_char {
    let Some(eng) = ENGINE.get() else {
        return reply_err("engine not initialized");
    };
    if json_cstr.is_null() {
        return reply_err("command is null");
    }
    let Ok(cmd_str) = CStr::from_ptr(json_cstr).to_str() else {
        return reply_err("invalid UTF-8 command");
    };
    let cmd: FfiCommand = match serde_json::from_str(cmd_str) {
        Ok(c) => c,
        Err(e) => return reply_err(format!("invalid command JSON: {e}")),
    };

    match cmd {
        FfiCommand::StartPairing => match eng.start_pairing() {
            Ok(port) => reply_ok(serde_json::json!({ "port": port })),
            Err(e) => reply_err(e),
        },
        FfiCommand::StopPairing => {
            eng.stop_pairing();
            reply_ok(true)
        }
        FfiCommand::StartOAuth => match eng.start_oauth() {
            Ok(url) => reply_ok(serde_json::json!({ "url": url })),
            Err(e) => reply_err(e),
        },
        FfiCommand::CancelOAuth => {
            eng.cancel_oauth();
            reply_ok(true)
        }
        FfiCommand::SignOut => {
            eng.sign_out();
            reply_ok(true)
        }
        FfiCommand::Reconnect => match eng.reconnect() {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::TogglePlayPause => match eng.toggle_play_pause() {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::Play => match eng.play() {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::Pause => match eng.pause() {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::Next => match eng.next_track() {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::Prev => match eng.prev_track() {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::Seek { position_ms } => match eng.seek_ms(position_ms) {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::SetShuffle { enabled } => match eng.set_shuffle(enabled) {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::SetRepeat { mode } => match eng.set_repeat(mode) {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::SetVolume { volume } => match eng.set_volume(volume) {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::PlayContext {
            context_uri,
            offset_uri,
            shuffle,
        } => match eng.play_context(context_uri, offset_uri, shuffle) {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::PlayTracks {
            uris,
            offset_index,
            shuffle,
        } => match eng.play_tracks(uris, offset_index, shuffle) {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::AddToQueue { uri } => match eng.add_to_queue(uri) {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::TransferHere => match eng.transfer_here() {
            Ok(()) => reply_ok(true),
            Err(e) => reply_err(e),
        },
        FfiCommand::SetDspConfig { config } => {
            eng.set_dsp_config(config);
            reply_ok(true)
        }
        FfiCommand::ApplyApoText { name, raw_text } => {
            let parsed = eng.apply_apo_text(name, raw_text);
            reply_ok(parsed)
        }
        FfiCommand::FormatApoText => {
            let txt = dsp::format_equalizer_apo(&eng.shared_dsp().get());
            reply_ok(serde_json::json!({ "text": txt }))
        }
        FfiCommand::SavePreset {
            id,
            name,
            raw_apo_text,
        } => {
            eng.save_preset(id, name, raw_apo_text);
            reply_ok(true)
        }
        FfiCommand::DeletePreset { id } => {
            eng.delete_preset(&id);
            reply_ok(true)
        }
        FfiCommand::UpdateSettings { settings } => {
            eng.update_settings(settings);
            reply_ok(true)
        }
        FfiCommand::ClearCache => {
            let remaining = eng.clear_audio_cache();
            reply_ok(serde_json::json!({ "cache_used_bytes": remaining }))
        }
        FfiCommand::FetchPlaylists => match eng.fetch_library_playlists() {
            Ok(list) => reply_ok(list),
            Err(e) => reply_err(e),
        },
        FfiCommand::FetchLikedSongs { offset, limit } => {
            match eng.fetch_liked_songs(offset, limit) {
                Ok(page) => reply_ok(page),
                Err(e) => reply_err(e),
            }
        }
        FfiCommand::FetchPlaylistTracks {
            playlist_id,
            offset,
            limit,
        } => match eng.fetch_playlist_tracks(&playlist_id, offset, limit) {
            Ok(page) => reply_ok(page),
            Err(e) => reply_err(e),
        },
        FfiCommand::FetchAlbumTracks { album_id } => match eng.fetch_album_tracks(&album_id) {
            Ok(tracks) => reply_ok(tracks),
            Err(e) => reply_err(e),
        },
        FfiCommand::Search { query } => match eng.search(&query) {
            Ok(res) => reply_ok(res),
            Err(e) => reply_err(e),
        },
    }
}

/// Real-time audio pull invoked by iOS `AVAudioSourceNode` render block (interleaved).
/// Writes `frame_count * 2` interleaved stereo `f32` samples at 44,100 Hz.
#[no_mangle]
pub unsafe extern "C" fn spotios_audio_pull(out_ptr: *mut c_float, frame_count: usize) -> usize {
    if out_ptr.is_null() || frame_count == 0 {
        return 0;
    }
    let slice = std::slice::from_raw_parts_mut(out_ptr, frame_count * 2);
    let Some(eng) = ENGINE.get() else {
        slice.fill(0.0);
        return 0;
    };
    eng.ring().pull_nonblocking(slice) / 2
}

/// Real-time audio pull for iOS `AVAudioSourceNode` standard non-interleaved (planar) Float32 buffers.
#[no_mangle]
pub unsafe extern "C" fn spotios_audio_pull_planar(
    left_ptr: *mut c_float,
    right_ptr: *mut c_float,
    frame_count: usize,
) -> usize {
    if left_ptr.is_null() || right_ptr.is_null() || frame_count == 0 {
        return 0;
    }
    let left = std::slice::from_raw_parts_mut(left_ptr, frame_count);
    let right = std::slice::from_raw_parts_mut(right_ptr, frame_count);
    let Some(eng) = ENGINE.get() else {
        left.fill(0.0);
        right.fill(0.0);
        return 0;
    };
    eng.ring().pull_planar_nonblocking(left, right)
}

/// Evaluates the current EQ frequency-response curve at `count` frequencies (Hz) into `out_db`.
#[no_mangle]
pub unsafe extern "C" fn spotios_eval_eq_curve(
    freqs_hz: *const f64,
    out_db: *mut f64,
    count: usize,
) {
    if freqs_hz.is_null() || out_db.is_null() || count == 0 {
        return;
    }
    let freqs = std::slice::from_raw_parts(freqs_hz, count);
    let out = std::slice::from_raw_parts_mut(out_db, count);
    let cfg = ENGINE
        .get()
        .map(|e| e.shared_dsp().get())
        .unwrap_or_default();
    let curve = dsp::evaluate_curve(&cfg, freqs, DEFAULT_SAMPLE_RATE);
    out.copy_from_slice(&curve);
}

/// Frees a C string allocated and returned by `spotios_*`.
#[no_mangle]
pub unsafe extern "C" fn spotios_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        let _ = CString::from_raw(ptr);
    }
}
