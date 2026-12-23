import Foundation
import SwiftUI

// MARK: - Models matching Rust JSON schema

enum FilterKind: String, Codable, CaseIterable, Identifiable {
    case peaking
    case lowShelf = "low_shelf"
    case highShelf = "high_shelf"
    case lowPass = "low_pass"
    case highPass = "high_pass"
    case notch
    case allPass = "all_pass"

    var id: String { rawValue }

    var shortLabel: String {
        switch self {
        case .peaking: return "PK"
        case .lowShelf: return "LS"
        case .highShelf: return "HS"
        case .lowPass: return "LP"
        case .highPass: return "HP"
        case .notch: return "NO"
        case .allPass: return "AP"
        }
    }

    var displayName: String {
        switch self {
        case .peaking: return "Peaking (PK)"
        case .lowShelf: return "Low Shelf (LS)"
        case .highShelf: return "High Shelf (HS)"
        case .lowPass: return "Low Pass (LP)"
        case .highPass: return "High Pass (HP)"
        case .notch: return "Notch (NO)"
        case .allPass: return "All Pass (AP)"
        }
    }
}

enum ChannelTarget: String, Codable, CaseIterable, Identifiable {
    case both
    case left
    case right

    var id: String { rawValue }

    var label: String {
        switch self {
        case .both: return "L+R"
        case .left: return "L"
        case .right: return "R"
        }
    }
}

struct EqBand: Codable, Equatable, Identifiable {
    var enabled: Bool
    var kind: FilterKind
    var freqHz: Double
    var gainDb: Double
    var q: Double
    var channel: ChannelTarget

    var id: String { "\(kind.rawValue)-\(freqHz)-\(gainDb)-\(q)-\(channel.rawValue)" }

    enum CodingKeys: String, CodingKey {
        case enabled
        case kind
        case freqHz = "freq_hz"
        case gainDb = "gain_db"
        case q
        case channel
    }
}

struct DspConfig: Codable, Equatable {
    var enabled: Bool
    var swapChannels: Bool
    var mono: Bool
    var balance: Double
    var preampDb: Double
    var limiterEnabled: Bool
    var bands: [EqBand]
    var activePresetName: String?
    var rawApoText: String

    enum CodingKeys: String, CodingKey {
        case enabled
        case swapChannels = "swap_channels"
        case mono
        case balance
        case preampDb = "preamp_db"
        case limiterEnabled = "limiter_enabled"
        case bands
        case activePresetName = "active_preset_name"
        case rawApoText = "raw_apo_text"
    }

    static let `default` = DspConfig(
        enabled: true,
        swapChannels: false,
        mono: false,
        balance: 0.0,
        preampDb: 0.0,
        limiterEnabled: true,
        bands: [],
        activePresetName: "Flat",
        rawApoText: ""
    )
}

struct SavedPreset: Codable, Identifiable, Equatable {
    var id: String
    var name: String
    var rawApoText: String

    enum CodingKeys: String, CodingKey {
        case id, name
        case rawApoText = "raw_apo_text"
    }
}

struct AppSettings: Codable, Equatable {
    var deviceName: String
    var bitrateKbps: UInt16
    var normalisation: Bool
    var gapless: Bool
    var autoplay: Bool
    var cacheLimitMb: UInt64

    enum CodingKeys: String, CodingKey {
        case deviceName = "device_name"
        case bitrateKbps = "bitrate_kbps"
        case normalisation, gapless, autoplay
        case cacheLimitMb = "cache_limit_mb"
    }

    static let `default` = AppSettings(
        deviceName: "SpotiOS",
        bitrateKbps: 320,
        normalisation: true,
        gapless: true,
        autoplay: true,
        cacheLimitMb: 2048
    )
}

enum PlaybackStatus: String, Codable {
    case stopped
    case loading
    case playing
    case paused
}

enum RepeatMode: String, Codable {
    case off
    case context
    case track

    var next: RepeatMode {
        switch self {
        case .off: return .context
        case .context: return .track
        case .track: return .off
        }
    }
}

struct NowPlayingTrack: Codable, Equatable {
    var uri: String
    var title: String
    var artists: String
    var album: String
    var artUrl: String?
    var durationMs: UInt32

    enum CodingKeys: String, CodingKey {
        case uri, title, artists, album
        case artUrl = "art_url"
        case durationMs = "duration_ms"
    }
}

struct StateSnapshot: Codable {
    var signedIn: Bool
    var connected: Bool
    var connecting: Bool
    var username: String
    var pairingActive: Bool
    var pairingPort: UInt16
    var oauthUrl: String?
    var playback: PlaybackStatus
    var track: NowPlayingTrack?
    var positionMs: UInt32
    var durationMs: UInt32
    var volume: UInt16
    var shuffle: Bool
    var repeatMode: RepeatMode
    var error: String?
    var cacheUsedBytes: UInt64
    var settings: AppSettings
    var dsp: DspConfig
    var presets: [SavedPreset]

    enum CodingKeys: String, CodingKey {
        case signedIn = "signed_in"
        case connected, connecting, username
        case pairingActive = "pairing_active"
        case pairingPort = "pairing_port"
        case oauthUrl = "oauth_url"
        case playback, track
        case positionMs = "position_ms"
        case durationMs = "duration_ms"
        case volume, shuffle
        case repeatMode = "repeat"
        case error
        case cacheUsedBytes = "cache_used_bytes"
        case settings, dsp, presets
    }

    static let empty = StateSnapshot(
        signedIn: false,
        connected: false,
        connecting: false,
        username: "",
        pairingActive: false,
        pairingPort: 0,
        oauthUrl: nil,
        playback: .stopped,
        track: nil,
        positionMs: 0,
        durationMs: 0,
        volume: 65535,
        shuffle: false,
        repeatMode: .off,
        error: nil,
        cacheUsedBytes: 0,
        settings: .default,
        dsp: .default,
        presets: []
    )
}

struct PlaylistSummary: Codable, Identifiable, Hashable {
    var id: String
    var uri: String
    var name: String
    var description: String?
    var owner: String
    var artUrl: String?
    var totalTracks: UInt32

    enum CodingKeys: String, CodingKey {
        case id, uri, name, description, owner
        case artUrl = "art_url"
        case totalTracks = "total_tracks"
    }
}

struct TrackInfo: Codable, Identifiable, Hashable {
    var id: String
    var uri: String
    var title: String
    var artists: String
    var album: String
    var albumUri: String?
    var artUrl: String?
    var durationMs: UInt32
    var explicit: Bool

    enum CodingKeys: String, CodingKey {
        case id, uri, title, artists, album
        case albumUri = "album_uri"
        case artUrl = "art_url"
        case durationMs = "duration_ms"
        case explicit
    }
}

struct TrackPage: Codable {
    var items: [TrackInfo]
    var total: UInt32
    var offset: UInt32
    var hasMore: Bool

    enum CodingKeys: String, CodingKey {
        case items, total, offset
        case hasMore = "has_more"
    }
}

struct SearchResponse: Codable {
    var tracks: [TrackInfo]
    var playlists: [PlaylistSummary]
}

struct ApoParseResult: Codable {
    var preampDb: Double
    var swapChannelsDirective: Bool?
    var bands: [EqBand]
    var warnings: [String]

    enum CodingKeys: String, CodingKey {
        case preampDb = "preamp_db"
        case swapChannelsDirective = "swap_channels_directive"
        case bands, warnings
    }
}

private struct FfiReply<T: Decodable>: Decodable {
    let ok: Bool
    let data: T?
    let error: String?
}

// MARK: - Core ViewModel

@MainActor
final class SpotiCore: ObservableObject {
    @Published var state: StateSnapshot = .empty
    @Published var playlists: [PlaylistSummary] = []
    @Published var isLoadingLibrary = false
    @Published var toastMessage: String?
    @Published var oauthBrowserURL: URL?
    @Published var showNowPlaying = false

    let audio = AudioEngineManager()
    private let bonjour = BonjourAdvertiser()
    private var pollTimer: Timer?
    private var hasLoadedInitialLibrary = false
    private let ffiQueue = DispatchQueue(label: "com.spotios.ffi", qos: .userInitiated)

    init() {
        initializeRustCore()
        wireRemoteControls()
        startPolling()
    }

    private func initializeRustCore() {
        let baseURL = FileManager.default
            .urls(for: .applicationSupportDirectory, in: .userDomainMask)
            .first!
            .appendingPathComponent("SpotiOS", isDirectory: true)
        try? FileManager.default.createDirectory(at: baseURL, withIntermediateDirectories: true)

        baseURL.path.withCString { cStr in
            if let res = spotios_init(cStr) {
                spotios_free_string(res)
            }
        }
        refreshStateSync()
    }

    private func wireRemoteControls() {
        audio.onRemotePlay = { [weak self] in self?.play() }
        audio.onRemotePause = { [weak self] in self?.pause() }
        audio.onRemoteToggle = { [weak self] in self?.togglePlayPause() }
        audio.onRemoteNext = { [weak self] in self?.nextTrack() }
        audio.onRemotePrev = { [weak self] in self?.prevTrack() }
        audio.onRemoteSeek = { [weak self] ms in self?.seek(ms: ms) }
    }

    private func startPolling() {
        pollTimer?.invalidate()
        pollTimer = Timer.scheduledTimer(withTimeInterval: 0.45, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.refreshStateSync()
            }
        }
    }

    private func refreshStateSync() {
        guard let ptr = spotios_get_state() else { return }
        defer { spotios_free_string(ptr) }
        let json = String(cString: ptr)
        guard let data = json.data(using: .utf8),
              let reply = try? JSONDecoder().decode(FfiReply<StateSnapshot>.self, from: data),
              let snap = reply.data
        else { return }

        let wasConnected = state.connected
        let wasPairing = state.pairingActive
        state = snap

        if snap.playback == .playing {
            audio.ensureRunning()
        }
        audio.updateNowPlaying(
            track: snap.track,
            isPlaying: snap.playback == .playing,
            positionMs: snap.positionMs,
            durationMs: snap.durationMs
        )

        if wasPairing && !snap.pairingActive {
            bonjour.stop()
        }
        if snap.connected && oauthBrowserURL != nil {
            oauthBrowserURL = nil
        }

        if snap.connected && (!wasConnected || !hasLoadedInitialLibrary) {
            hasLoadedInitialLibrary = true
            Task { await loadPlaylists() }
        }
        if !snap.signedIn {
            hasLoadedInitialLibrary = false
            playlists = []
        }
    }

    private func sendCommand<T: Decodable>(_ payload: [String: Any], decodeAs: T.Type) async -> Result<T, Error> {
        await withCheckedContinuation { continuation in
            ffiQueue.async {
                guard let reqData = try? JSONSerialization.data(withJSONObject: payload),
                      let reqStr = String(data: reqData, encoding: .utf8)
                else {
                    continuation.resume(returning: .failure(NSError(domain: "SpotiOS", code: -1, userInfo: [NSLocalizedDescriptionKey: "JSON encoding failed"])))
                    return
                }
                let rawReply: String? = reqStr.withCString { cStr in
                    guard let ptr = spotios_command(cStr) else { return nil }
                    defer { spotios_free_string(ptr) }
                    return String(cString: ptr)
                }
                guard let rawReply, let data = rawReply.data(using: .utf8),
                      let parsed = try? JSONDecoder().decode(FfiReply<T>.self, from: data)
                else {
                    continuation.resume(returning: .failure(NSError(domain: "SpotiOS", code: -2, userInfo: [NSLocalizedDescriptionKey: "Invalid FFI response"])))
                    return
                }
                if parsed.ok, let value = parsed.data {
                    continuation.resume(returning: .success(value))
                } else {
                    continuation.resume(returning: .failure(NSError(domain: "SpotiOS", code: -3, userInfo: [NSLocalizedDescriptionKey: parsed.error ?? "Unknown error"])))
                }
            }
        }
    }

    private func fireCommand(_ payload: [String: Any]) {
        Task {
            let res: Result<Bool, Error> = await sendCommand(payload, decodeAs: Bool.self)
            if case .failure(let err) = res {
                showToast(err.localizedDescription)
            }
            refreshStateSync()
        }
    }

    func showToast(_ message: String) {
        toastMessage = message
        Task {
            try? await Task.sleep(nanoseconds: 2_800_000_000)
            if toastMessage == message {
                toastMessage = nil
            }
        }
    }

    // MARK: - Auth & Pairing

    func startLocalPairing() {
        // Keep silent CoreAudio playback active so iOS does not suspend the local pairing
        // TCP listener & Bonjour advertisement when switching to the official Spotify app.
        audio.ensureRunning()
        Task {
            struct PortReply: Decodable { let port: UInt16 }
            let res = await sendCommand(["cmd": "start_pairing"], decodeAs: PortReply.self)
            switch res {
            case .success(let info):
                bonjour.start(name: state.settings.deviceName, port: Int(info.port))
                refreshStateSync()
            case .failure(let err):
                showToast("Ошибка запуска локального подключения: \(err.localizedDescription)")
            }
        }
    }

    func stopLocalPairing() {
        bonjour.stop()
        fireCommand(["cmd": "stop_pairing"])
    }

    func startOAuthLogin() {
        Task {
            struct UrlReply: Decodable { let url: String }
            let res = await sendCommand(["cmd": "start_oauth"], decodeAs: UrlReply.self)
            switch res {
            case .success(let info):
                oauthBrowserURL = URL(string: info.url)
                refreshStateSync()
            case .failure(let err):
                showToast("Ошибка OAuth: \(err.localizedDescription)")
            }
        }
    }

    func cancelOAuthLogin() {
        oauthBrowserURL = nil
        fireCommand(["cmd": "cancel_oauth"])
    }

    func signOut() {
        bonjour.stop()
        oauthBrowserURL = nil
        fireCommand(["cmd": "sign_out"])
    }

    func reconnect() {
        fireCommand(["cmd": "reconnect"])
    }

    // MARK: - Playback

    func playContext(uri: String, offsetUri: String? = nil, shuffle: Bool? = nil) {
        audio.ensureRunning()
        var payload: [String: Any] = ["cmd": "play_context", "context_uri": uri]
        if let offsetUri { payload["offset_uri"] = offsetUri }
        if let shuffle { payload["shuffle"] = shuffle }
        fireCommand(payload)
    }

    func playTracks(uris: [String], offsetIndex: UInt32? = nil, shuffle: Bool? = nil) {
        audio.ensureRunning()
        var payload: [String: Any] = ["cmd": "play_tracks", "uris": uris]
        if let offsetIndex { payload["offset_index"] = offsetIndex }
        if let shuffle { payload["shuffle"] = shuffle }
        fireCommand(payload)
    }

    func togglePlayPause() {
        audio.ensureRunning()
        fireCommand(["cmd": "toggle_play_pause"])
    }

    func play() {
        audio.ensureRunning()
        fireCommand(["cmd": "play"])
    }

    func pause() {
        fireCommand(["cmd": "pause"])
    }

    func nextTrack() {
        audio.ensureRunning()
        fireCommand(["cmd": "next"])
    }

    func prevTrack() {
        audio.ensureRunning()
        fireCommand(["cmd": "prev"])
    }

    func seek(ms: UInt32) {
        fireCommand(["cmd": "seek", "position_ms": ms])
    }

    func setShuffle(_ enabled: Bool) {
        fireCommand(["cmd": "set_shuffle", "enabled": enabled])
    }

    func cycleRepeat() {
        fireCommand(["cmd": "set_repeat", "mode": state.repeatMode.next.rawValue])
    }

    func addToQueue(uri: String) {
        fireCommand(["cmd": "add_to_queue", "uri": uri])
        showToast("Добавлено в очередь")
    }

    // MARK: - DSP & Equalizer APO

    func updateDsp(_ config: DspConfig) {
        state.dsp = config
        guard let encoded = try? JSONEncoder().encode(config),
              let dict = try? JSONSerialization.jsonObject(with: encoded) as? [String: Any]
        else { return }
        fireCommand(["cmd": "set_dsp_config", "config": dict])
    }

    func toggleSwapChannels() {
        var cfg = state.dsp
        cfg.swapChannels.toggle()
        updateDsp(cfg)
    }

    func applyApoText(name: String?, rawText: String) async -> ApoParseResult? {
        var payload: [String: Any] = ["cmd": "apply_apo_text", "raw_text": rawText]
        if let name { payload["name"] = name }
        let res = await sendCommand(payload, decodeAs: ApoParseResult.self)
        refreshStateSync()
        switch res {
        case .success(let parsed):
            showToast("Применено полос: \(parsed.bands.count)")
            return parsed
        case .failure(let err):
            showToast(err.localizedDescription)
            return nil
        }
    }

    func savePreset(name: String, rawText: String) {
        let id = UUID().uuidString
        fireCommand([
            "cmd": "save_preset",
            "id": id,
            "name": name,
            "raw_apo_text": rawText,
        ])
        showToast("Пресет «\(name)» сохранён")
    }

    func deletePreset(id: String) {
        fireCommand(["cmd": "delete_preset", "id": id])
    }

    func exportCurrentApoText() async -> String {
        struct TextReply: Decodable { let text: String }
        let res = await sendCommand(["cmd": "format_apo_text"], decodeAs: TextReply.self)
        if case .success(let val) = res {
            return val.text
        }
        return state.dsp.rawApoText
    }

    func evaluateEqCurve(freqs: [Double]) -> [Double] {
        var out = Array(repeating: 0.0, count: freqs.count)
        freqs.withUnsafeBufferPointer { fPtr in
            out.withUnsafeMutableBufferPointer { oPtr in
                spotios_eval_eq_curve(fPtr.baseAddress, oPtr.baseAddress, freqs.count)
            }
        }
        return out
    }

    // MARK: - Settings & Cache

    func updateSettings(_ settings: AppSettings) {
        state.settings = settings
        guard let encoded = try? JSONEncoder().encode(settings),
              let dict = try? JSONSerialization.jsonObject(with: encoded) as? [String: Any]
        else { return }
        fireCommand(["cmd": "update_settings", "settings": dict])
        showToast("Настройки применены")
    }

    func clearCache() {
        Task {
            struct CacheReply: Decodable { let cache_used_bytes: UInt64 }
            _ = await sendCommand(["cmd": "clear_cache"], decodeAs: CacheReply.self)
            refreshStateSync()
            showToast("Кэш очищен")
        }
    }

    // MARK: - Catalog

    func loadPlaylists() async {
        isLoadingLibrary = true
        defer { isLoadingLibrary = false }
        let res = await sendCommand(["cmd": "fetch_playlists"], decodeAs: [PlaylistSummary].self)
        switch res {
        case .success(let list):
            playlists = list
        case .failure(let err):
            showToast("Библиотека: \(err.localizedDescription)")
        }
    }

    func fetchLikedSongs(offset: UInt32 = 0, limit: UInt32 = 100) async -> TrackPage? {
        let res = await sendCommand(
            ["cmd": "fetch_liked_songs", "offset": offset, "limit": limit],
            decodeAs: TrackPage.self
        )
        switch res {
        case .success(let page): return page
        case .failure(let err):
            showToast("Любимые треки: \(err.localizedDescription)")
            return nil
        }
    }

    func fetchPlaylistTracks(playlistId: String, offset: UInt32 = 0, limit: UInt32 = 100) async -> TrackPage? {
        let res = await sendCommand(
            ["cmd": "fetch_playlist_tracks", "playlist_id": playlistId, "offset": offset, "limit": limit],
            decodeAs: TrackPage.self
        )
        switch res {
        case .success(let page): return page
        case .failure(let err):
            showToast("Плейлист: \(err.localizedDescription)")
            return nil
        }
    }

    func search(query: String) async -> SearchResponse? {
        let res = await sendCommand(["cmd": "search", "query": query], decodeAs: SearchResponse.self)
        switch res {
        case .success(let data): return data
        case .failure(let err):
            showToast("Поиск: \(err.localizedDescription)")
            return nil
        }
    }
}
