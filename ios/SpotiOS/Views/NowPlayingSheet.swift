import SwiftUI

struct NowPlayingSheet: View {
    @EnvironmentObject var core: SpotiCore
    @Environment(\.dismiss) private var dismiss

    @State private var isScrubbing = false
    @State private var scrubPositionMs: Double = 0
    @State private var showEqSheet = false

    private var currentPosition: Double {
        isScrubbing ? scrubPositionMs : Double(core.state.positionMs)
    }

    private var duration: Double {
        max(1.0, Double(core.state.durationMs))
    }

    var body: some View {
        ZStack {
            LinearGradient(
                colors: [
                    Color(red: 0.14, green: 0.18, blue: 0.16),
                    SpotiTheme.background,
                    Color.black,
                ],
                startPoint: .top,
                endPoint: .bottom
            )
            .ignoresSafeArea()

            VStack(spacing: 24) {
                // Top bar
                HStack {
                    Button {
                        dismiss()
                    } label: {
                        Image(systemName: "chevron.down")
                            .font(.system(size: 20, weight: .semibold))
                            .foregroundColor(.white)
                            .frame(width: 40, height: 40)
                    }

                    Spacer()

                    VStack(spacing: 2) {
                        Text("СЕЙЧАС ИГРАЕТ")
                            .font(.system(size: 10, weight: .bold))
                            .tracking(1.2)
                            .foregroundColor(SpotiTheme.textSecondary)
                        Text(core.state.track?.album ?? "SpotiOS")
                            .font(.caption.weight(.semibold))
                            .foregroundColor(.white)
                            .lineLimit(1)
                    }

                    Spacer()

                    Button {
                        showEqSheet = true
                    } label: {
                        Image(systemName: "slider.vertical.3")
                            .font(.system(size: 18, weight: .semibold))
                            .foregroundColor(core.state.dsp.enabled ? SpotiTheme.accent : .white)
                            .frame(width: 40, height: 40)
                    }
                }
                .padding(.top, 8)

                Spacer(minLength: 4)

                // Large Album Artwork
                ArtworkView(
                    urlString: core.state.track?.artUrl,
                    size: min(UIScreen.main.bounds.width - 56, 340),
                    cornerRadius: 12
                )
                .shadow(color: .black.opacity(0.6), radius: 22, y: 12)

                Spacer(minLength: 4)

                // Title & Artist
                VStack(alignment: .leading, spacing: 4) {
                    Text(core.state.track?.title ?? "Ничего не играет")
                        .font(.title2.bold())
                        .foregroundColor(.white)
                        .lineLimit(2)
                    Text(core.state.track?.artists ?? "")
                        .font(.body)
                        .foregroundColor(SpotiTheme.textSecondary)
                        .lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                // Scrubber
                VStack(spacing: 4) {
                    Slider(
                        value: Binding(
                            get: { min(currentPosition, duration) },
                            set: { newVal in
                                isScrubbing = true
                                scrubPositionMs = newVal
                            }
                        ),
                        in: 0...duration,
                        onEditingChanged: { editing in
                            if !editing {
                                core.seek(ms: UInt32(scrubPositionMs))
                                isScrubbing = false
                            }
                        }
                    )
                    .tint(.white)

                    HStack {
                        Text(SpotiTheme.formatTime(ms: UInt32(currentPosition)))
                        Spacer()
                        Text(SpotiTheme.formatTime(ms: core.state.durationMs))
                    }
                    .font(.caption2)
                    .foregroundColor(SpotiTheme.textSecondary)
                    .monospacedDigit()
                }

                // Transport Controls
                HStack {
                    Button {
                        core.setShuffle(!core.state.shuffle)
                    } label: {
                        Image(systemName: "shuffle")
                            .font(.system(size: 20))
                            .foregroundColor(core.state.shuffle ? SpotiTheme.accent : SpotiTheme.textSecondary)
                    }

                    Spacer()

                    Button {
                        core.prevTrack()
                    } label: {
                        Image(systemName: "backward.end.fill")
                            .font(.system(size: 28))
                            .foregroundColor(.white)
                    }

                    Spacer()

                    Button {
                        core.togglePlayPause()
                    } label: {
                        ZStack {
                            Circle()
                                .fill(Color.white)
                                .frame(width: 68, height: 68)
                            Image(systemName: core.state.playback == .playing ? "pause.fill" : "play.fill")
                                .font(.system(size: 28, weight: .bold))
                                .foregroundColor(.black)
                        }
                    }

                    Spacer()

                    Button {
                        core.nextTrack()
                    } label: {
                        Image(systemName: "forward.end.fill")
                            .font(.system(size: 28))
                            .foregroundColor(.white)
                    }

                    Spacer()

                    Button {
                        core.cycleRepeat()
                    } label: {
                        Image(systemName: core.state.repeatMode == .track ? "repeat.1" : "repeat")
                            .font(.system(size: 20))
                            .foregroundColor(core.state.repeatMode == .off ? SpotiTheme.textSecondary : SpotiTheme.accent)
                    }
                }
                .padding(.vertical, 4)

                // Quick DSP pills right inside the player
                HStack(spacing: 10) {
                    Button {
                        core.toggleSwapChannels()
                    } label: {
                        HStack(spacing: 6) {
                            Image(systemName: "arrow.left.arrow.right")
                            Text(core.state.dsp.swapChannels ? "L ↔ R: ВКЛ" : "Свап L ↔ R")
                                .font(.caption.weight(.semibold))
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 9)
                        .background(core.state.dsp.swapChannels ? SpotiTheme.accent.opacity(0.24) : SpotiTheme.card)
                        .foregroundColor(core.state.dsp.swapChannels ? SpotiTheme.accent : .white)
                        .clipShape(Capsule())
                    }

                    Button {
                        showEqSheet = true
                    } label: {
                        HStack(spacing: 6) {
                            Image(systemName: "slider.vertical.3")
                            Text(core.state.dsp.activePresetName ?? "Эквалайзер APO")
                                .font(.caption.weight(.semibold))
                                .lineLimit(1)
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 9)
                        .background(core.state.dsp.enabled ? SpotiTheme.accent.opacity(0.24) : SpotiTheme.card)
                        .foregroundColor(core.state.dsp.enabled ? SpotiTheme.accent : .white)
                        .clipShape(Capsule())
                    }
                }
                .padding(.bottom, 16)
            }
            .padding(.horizontal, 24)
        }
        .sheet(isPresented: $showEqSheet) {
            EqualizerView()
                .environmentObject(core)
        }
    }
}
