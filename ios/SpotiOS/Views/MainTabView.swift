import SwiftUI

struct MainTabView: View {
    @EnvironmentObject var core: SpotiCore
    @State private var selectedTab = 0

    var body: some View {
        ZStack(alignment: .bottom) {
            TabView(selection: $selectedTab) {
                LibraryView()
                    .tabItem {
                        Label("Медиатека", systemImage: "books.vertical.fill")
                    }
                    .tag(0)

                SearchView()
                    .tabItem {
                        Label("Поиск", systemImage: "magnifyingglass")
                    }
                    .tag(1)

                EqualizerView()
                    .tabItem {
                        Label("Эквалайзер", systemImage: "slider.vertical.3")
                    }
                    .tag(2)

                SettingsView()
                    .tabItem {
                        Label("Настройки", systemImage: "gearshape.fill")
                    }
                    .tag(3)
            }
            .tint(SpotiTheme.accent)

            if let track = core.state.track {
                MiniPlayerBar(track: track)
                    .padding(.horizontal, 8)
                    .padding(.bottom, 54)
            }
        }
        .sheet(isPresented: $core.showNowPlaying) {
            NowPlayingSheet()
                .environmentObject(core)
        }
    }
}

struct MiniPlayerBar: View {
    @EnvironmentObject var core: SpotiCore
    let track: NowPlayingTrack

    private var progress: Double {
        guard core.state.durationMs > 0 else { return 0 }
        return min(1.0, max(0.0, Double(core.state.positionMs) / Double(core.state.durationMs)))
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                ArtworkView(urlString: track.artUrl, size: 42, cornerRadius: 5)

                VStack(alignment: .leading, spacing: 2) {
                    Text(track.title)
                        .font(.subheadline.weight(.semibold))
                        .foregroundColor(.white)
                        .lineLimit(1)
                    HStack(spacing: 6) {
                        Text(track.artists)
                            .font(.caption)
                            .foregroundColor(SpotiTheme.textSecondary)
                            .lineLimit(1)

                        if core.state.dsp.swapChannels {
                            Text("L↔R")
                                .font(.system(size: 9, weight: .bold))
                                .padding(.horizontal, 5)
                                .padding(.vertical, 1)
                                .background(SpotiTheme.accent.opacity(0.25))
                                .foregroundColor(SpotiTheme.accent)
                                .clipShape(Capsule())
                        }
                    }
                }

                Spacer()

                Button {
                    core.togglePlayPause()
                } label: {
                    Image(systemName: core.state.playback == .playing ? "pause.fill" : "play.fill")
                        .font(.system(size: 20))
                        .foregroundColor(.white)
                        .frame(width: 38, height: 38)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)

            // Thin Spotify progress line
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Rectangle().fill(Color.white.opacity(0.14))
                    Rectangle()
                        .fill(Color.white)
                        .frame(width: geo.size.width * progress)
                }
            }
            .frame(height: 2)
            .padding(.horizontal, 8)
        }
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(Color(red: 0.16, green: 0.16, blue: 0.17))
                .shadow(color: .black.opacity(0.45), radius: 8, y: 4)
        )
        .contentShape(Rectangle())
        .onTapGesture {
            core.showNowPlaying = true
        }
    }
}
