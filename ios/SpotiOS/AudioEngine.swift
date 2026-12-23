import AVFoundation
import Foundation
import MediaPlayer
import UIKit

/// Owns iOS `AVAudioSession`, `AVAudioEngine` pulling stereo PCM from Rust,
/// and Lock Screen / AirPods media controls (`MPNowPlayingInfoCenter`).
final class AudioEngineManager {
    private let engine = AVAudioEngine()
    private var sourceNode: AVAudioSourceNode?
    private var started = false

    private var lastArtworkURL: String?
    private var cachedArtwork: MPMediaItemArtwork?

    var onRemotePlay: (() -> Void)?
    var onRemotePause: (() -> Void)?
    var onRemoteToggle: (() -> Void)?
    var onRemoteNext: (() -> Void)?
    var onRemotePrev: (() -> Void)?
    var onRemoteSeek: ((UInt32) -> Void)?

    init() {
        configureAudioSession()
        configureEngine()
        configureRemoteCommands()
        observeAudioNotifications()
    }

    private func configureAudioSession() {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [])
            try session.setPreferredSampleRate(44_100)
            try session.setActive(true)
        } catch {
            print("[SpotiOS] AVAudioSession setup failed: \(error)")
        }
    }

    private func configureEngine() {
        guard let format = AVAudioFormat(
            commonFormat: .pcmFormatFloat32,
            sampleRate: 44_100,
            channels: 2,
            interleaved: true
        ) else {
            return
        }

        let node = AVAudioSourceNode(format: format) { _, _, frameCount, audioBufferList -> OSStatus in
            let abl = UnsafeMutableAudioBufferListPointer(audioBufferList)
            guard let first = abl.first, let mData = first.mData else {
                return noErr
            }
            let ptr = mData.assumingMemoryBound(to: Float.self)
            _ = spotios_audio_pull(ptr, Int(frameCount))
            return noErr
        }

        sourceNode = node
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        engine.prepare()
    }

    func ensureRunning() {
        if started && engine.isRunning {
            return
        }
        configureAudioSession()
        do {
            try engine.start()
            started = true
        } catch {
            print("[SpotiOS] AVAudioEngine start failed: \(error)")
        }
    }

    func updateNowPlaying(
        track: NowPlayingTrack?,
        isPlaying: Bool,
        positionMs: UInt32,
        durationMs: UInt32
    ) {
        guard let track else {
            MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
            return
        }

        var info: [String: Any] = [
            MPMediaItemPropertyTitle: track.title,
            MPMediaItemPropertyArtist: track.artists,
            MPMediaItemPropertyAlbumTitle: track.album,
            MPMediaItemPropertyPlaybackDuration: Double(durationMs) / 1000.0,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: Double(positionMs) / 1000.0,
            MPNowPlayingInfoPropertyPlaybackRate: isPlaying ? 1.0 : 0.0,
        ]

        if let cachedArtwork, lastArtworkURL == track.artUrl {
            info[MPMediaItemPropertyArtwork] = cachedArtwork
        } else if let urlStr = track.artUrl, urlStr != lastArtworkURL, let url = URL(string: urlStr) {
            lastArtworkURL = urlStr
            cachedArtwork = nil
            URLSession.shared.dataTask(with: url) { [weak self] data, _, _ in
                guard let self, let data, let img = UIImage(data: data) else { return }
                let artwork = MPMediaItemArtwork(boundsSize: img.size) { _ in img }
                DispatchQueue.main.async {
                    self.cachedArtwork = artwork
                    var updated = MPNowPlayingInfoCenter.default().nowPlayingInfo ?? info
                    updated[MPMediaItemPropertyArtwork] = artwork
                    MPNowPlayingInfoCenter.default().nowPlayingInfo = updated
                }
            }.resume()
        }

        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    private func configureRemoteCommands() {
        let center = MPRemoteCommandCenter.shared()

        center.playCommand.isEnabled = true
        center.playCommand.addTarget { [weak self] _ in
            self?.ensureRunning()
            self?.onRemotePlay?()
            return .success
        }

        center.pauseCommand.isEnabled = true
        center.pauseCommand.addTarget { [weak self] _ in
            self?.onRemotePause?()
            return .success
        }

        center.togglePlayPauseCommand.isEnabled = true
        center.togglePlayPauseCommand.addTarget { [weak self] _ in
            self?.ensureRunning()
            self?.onRemoteToggle?()
            return .success
        }

        center.nextTrackCommand.isEnabled = true
        center.nextTrackCommand.addTarget { [weak self] _ in
            self?.onRemoteNext?()
            return .success
        }

        center.previousTrackCommand.isEnabled = true
        center.previousTrackCommand.addTarget { [weak self] _ in
            self?.onRemotePrev?()
            return .success
        }

        center.changePlaybackPositionCommand.isEnabled = true
        center.changePlaybackPositionCommand.addTarget { [weak self] event in
            guard let posEvent = event as? MPChangePlaybackPositionCommandEvent else {
                return .commandFailed
            }
            let ms = UInt32(max(0, posEvent.positionTime * 1000.0))
            self?.onRemoteSeek?(ms)
            return .success
        }
    }

    private func observeAudioNotifications() {
        NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: nil,
            queue: .main
        ) { [weak self] note in
            guard let self,
                  let info = note.userInfo,
                  let rawType = info[AVAudioSessionInterruptionTypeKey] as? UInt,
                  let type = AVAudioSession.InterruptionType(rawValue: rawType)
            else { return }

            switch type {
            case .began:
                self.onRemotePause?()
            case .ended:
                if let rawOpts = info[AVAudioSessionInterruptionOptionKey] as? UInt,
                   AVAudioSession.InterruptionOptions(rawValue: rawOpts).contains(.shouldResume) {
                    self.ensureRunning()
                    self.onRemotePlay?()
                }
            @unknown default:
                break
            }
        }

        NotificationCenter.default.addObserver(
            forName: AVAudioSession.routeChangeNotification,
            object: nil,
            queue: .main
        ) { [weak self] note in
            guard let self,
                  let info = note.userInfo,
                  let rawReason = info[AVAudioSessionRouteChangeReasonKey] as? UInt,
                  let reason = AVAudioSession.RouteChangeReason(rawValue: rawReason)
            else { return }

            if reason == .oldDeviceUnavailable {
                // Headphones disconnected -> pause cleanly
                self.onRemotePause?()
            }
        }
    }
}
