import SwiftUI

struct LibraryView: View {
    @EnvironmentObject var core: SpotiCore
    @State private var filterText = ""

    private var filteredPlaylists: [PlaylistSummary] {
        let q = filterText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if q.isEmpty { return core.playlists }
        return core.playlists.filter { $0.name.lowercased().contains(q) }
    }

    var body: some View {
        NavigationStack {
            List {
                // Connection status pill if connecting or failed
                if !core.state.connected {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 10) {
                            if core.state.connecting {
                                ProgressView()
                                    .tint(SpotiTheme.accent)
                            } else {
                                Image(systemName: "exclamationmark.triangle.fill")
                                    .foregroundColor(.orange)
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(core.state.connecting ? "Подключение к Spotify…" : "Не удалось подключиться")
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundColor(.white)
                                if let err = core.state.error, !err.isEmpty {
                                    Text(err)
                                        .font(.caption)
                                        .foregroundColor(.orange)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                            }
                            Spacer()
                        }

                        HStack(spacing: 12) {
                            Button("Повторить") { core.reconnect() }
                                .font(.caption.weight(.semibold))
                                .padding(.horizontal, 12)
                                .padding(.vertical, 6)
                                .background(SpotiTheme.accent.opacity(0.2))
                                .foregroundColor(SpotiTheme.accent)
                                .clipShape(Capsule())

                            Button("Выйти / другой вход") { core.signOut() }
                                .font(.caption.weight(.semibold))
                                .padding(.horizontal, 12)
                                .padding(.vertical, 6)
                                .background(Color.white.opacity(0.1))
                                .foregroundColor(.white)
                                .clipShape(Capsule())
                        }
                    }
                    .padding(.vertical, 4)
                    .listRowBackground(SpotiTheme.surface)
                }

                // Liked Songs pinned card
                Section {
                    NavigationLink {
                        LikedSongsView()
                    } label: {
                        HStack(spacing: 14) {
                            ZStack {
                                LinearGradient(
                                    colors: [Color(red: 0.27, green: 0.18, blue: 0.85), Color(red: 0.56, green: 0.78, blue: 0.76)],
                                    startPoint: .topLeading,
                                    endPoint: .bottomTrailing
                                )
                                Image(systemName: "heart.fill")
                                    .font(.system(size: 24))
                                    .foregroundColor(.white)
                            }
                            .frame(width: 56, height: 56)
                            .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))

                            VStack(alignment: .leading, spacing: 3) {
                                Text("Любимые треки")
                                    .font(.body.weight(.semibold))
                                    .foregroundColor(.white)
                                Text("Коллекция • \(core.state.username.isEmpty ? "Spotify" : core.state.username)")
                                    .font(.caption)
                                    .foregroundColor(SpotiTheme.textSecondary)
                            }
                        }
                        .padding(.vertical, 4)
                    }
                    .listRowBackground(SpotiTheme.background)
                }

                // Playlists
                Section {
                    if core.isLoadingLibrary && core.playlists.isEmpty {
                        HStack {
                            Spacer()
                            ProgressView("Загружаем плейлисты…")
                                .tint(SpotiTheme.accent)
                            Spacer()
                        }
                        .padding(.vertical, 24)
                        .listRowBackground(SpotiTheme.background)
                    } else if filteredPlaylists.isEmpty {
                        Text(core.playlists.isEmpty ? "Плейлисты пока не загружены. Потяните вниз для обновления." : "Ничего не найдено")
                            .font(.subheadline)
                            .foregroundColor(SpotiTheme.textSecondary)
                            .listRowBackground(SpotiTheme.background)
                    } else {
                        ForEach(filteredPlaylists) { playlist in
                            NavigationLink {
                                PlaylistDetailView(playlist: playlist)
                            } label: {
                                HStack(spacing: 14) {
                                    ArtworkView(urlString: playlist.artUrl, size: 56, cornerRadius: 6)
                                    VStack(alignment: .leading, spacing: 3) {
                                        Text(playlist.name)
                                            .font(.body.weight(.medium))
                                            .foregroundColor(.white)
                                            .lineLimit(1)
                                        Text("Плейлист • \(playlist.totalTracks) треков")
                                            .font(.caption)
                                            .foregroundColor(SpotiTheme.textSecondary)
                                            .lineLimit(1)
                                    }
                                }
                                .padding(.vertical, 2)
                            }
                            .listRowBackground(SpotiTheme.background)
                        }
                    }
                } header: {
                    Text("Плейлисты")
                        .font(.headline)
                        .foregroundColor(.white)
                        .textCase(nil)
                }

                // Bottom padding so MiniPlayer never covers the last playlist
                Color.clear
                    .frame(height: 84)
                    .listRowBackground(SpotiTheme.background)
                    .listRowSeparator(.hidden)
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .background(SpotiTheme.background)
            .navigationTitle("Медиатека")
            .searchable(text: $filterText, prompt: "Фильтр плейлистов")
            .refreshable {
                await core.loadPlaylists()
            }
        }
    }
}

struct LikedSongsView: View {
    @EnvironmentObject var core: SpotiCore
    @State private var tracks: [TrackInfo] = []
    @State private var isLoading = false
    @State private var hasMore = false
    @State private var total: UInt32 = 0

    var body: some View {
        List {
            // Header
            VStack(spacing: 14) {
                ZStack {
                    LinearGradient(
                        colors: [Color(red: 0.27, green: 0.18, blue: 0.85), Color(red: 0.56, green: 0.78, blue: 0.76)],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                    Image(systemName: "heart.fill")
                        .font(.system(size: 56))
                        .foregroundColor(.white)
                }
                .frame(width: 160, height: 160)
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                .shadow(color: .black.opacity(0.5), radius: 14, y: 8)

                Text("Любимые треки")
                    .font(.title2.bold())
                    .foregroundColor(.white)

                if total > 0 {
                    Text("\(total) треков")
                        .font(.caption)
                        .foregroundColor(SpotiTheme.textSecondary)
                }

                HStack(spacing: 14) {
                    Button {
                        playAll(shuffle: false)
                    } label: {
                        Label("Слушать", systemImage: "play.fill")
                            .font(.subheadline.weight(.semibold))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 12)
                            .background(SpotiTheme.accent)
                            .foregroundColor(.black)
                            .clipShape(Capsule())
                    }

                    Button {
                        playAll(shuffle: true)
                    } label: {
                        Label("Перемешать", systemImage: "shuffle")
                            .font(.subheadline.weight(.semibold))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 12)
                            .background(SpotiTheme.card)
                            .foregroundColor(.white)
                            .clipShape(Capsule())
                    }
                }
            }
            .padding(.vertical, 12)
            .listRowBackground(SpotiTheme.background)
            .listRowSeparator(.hidden)

            if isLoading && tracks.isEmpty {
                HStack {
                    Spacer()
                    ProgressView().tint(SpotiTheme.accent)
                    Spacer()
                }
                .padding(.vertical, 24)
                .listRowBackground(SpotiTheme.background)
            } else {
                ForEach(Array(tracks.enumerated()), id: \.element.uri) { index, track in
                    TrackRowView(
                        track: track,
                        isCurrent: core.state.track?.uri == track.uri
                    )
                    .contentShape(Rectangle())
                    .onTapGesture {
                        let uris = tracks.map(\.uri)
                        core.playTracks(uris: uris, offsetIndex: UInt32(index), shuffle: false)
                    }
                    .contextMenu {
                        Button {
                            core.addToQueue(uri: track.uri)
                        } label: {
                            Label("Добавить в очередь", systemImage: "text.badge.plus")
                        }
                    }
                    .listRowBackground(SpotiTheme.background)
                }

                if hasMore {
                    Button {
                        Task { await loadMore() }
                    } label: {
                        HStack {
                            Spacer()
                            if isLoading {
                                ProgressView().tint(SpotiTheme.accent)
                            } else {
                                Text("Загрузить ещё")
                                    .font(.subheadline.weight(.medium))
                                    .foregroundColor(SpotiTheme.accent)
                            }
                            Spacer()
                        }
                        .padding(.vertical, 8)
                    }
                    .listRowBackground(SpotiTheme.background)
                }
            }

            Color.clear
                .frame(height: 84)
                .listRowBackground(SpotiTheme.background)
                .listRowSeparator(.hidden)
        }
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
        .background(SpotiTheme.background)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            if tracks.isEmpty {
                await loadInitial()
            }
        }
    }

    private func playAll(shuffle: Bool) {
        guard !tracks.isEmpty else { return }
        core.playTracks(uris: tracks.map(\.uri), offsetIndex: 0, shuffle: shuffle)
    }

    private func loadInitial() async {
        isLoading = true
        defer { isLoading = false }
        if let page = await core.fetchLikedSongs(offset: 0, limit: 100) {
            tracks = page.items
            total = page.total
            hasMore = page.hasMore
        }
    }

    private func loadMore() async {
        guard !isLoading else { return }
        isLoading = true
        defer { isLoading = false }
        if let page = await core.fetchLikedSongs(offset: UInt32(tracks.count), limit: 100) {
            tracks.append(contentsOf: page.items)
            total = max(total, page.total)
            hasMore = page.hasMore
        }
    }
}

struct PlaylistDetailView: View {
    @EnvironmentObject var core: SpotiCore
    let playlist: PlaylistSummary

    @State private var tracks: [TrackInfo] = []
    @State private var isLoading = false
    @State private var hasMore = false

    var body: some View {
        List {
            VStack(spacing: 14) {
                ArtworkView(urlString: playlist.artUrl, size: 170, cornerRadius: 10)
                    .shadow(color: .black.opacity(0.5), radius: 14, y: 8)

                Text(playlist.name)
                    .font(.title2.bold())
                    .foregroundColor(.white)
                    .multilineTextAlignment(.center)

                if let desc = playlist.description, !desc.isEmpty {
                    Text(desc)
                        .font(.caption)
                        .foregroundColor(SpotiTheme.textSecondary)
                        .multilineTextAlignment(.center)
                        .lineLimit(3)
                }

                HStack(spacing: 14) {
                    Button {
                        core.playContext(uri: playlist.uri, offsetUri: nil, shuffle: false)
                    } label: {
                        Label("Слушать", systemImage: "play.fill")
                            .font(.subheadline.weight(.semibold))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 12)
                            .background(SpotiTheme.accent)
                            .foregroundColor(.black)
                            .clipShape(Capsule())
                    }

                    Button {
                        core.playContext(uri: playlist.uri, offsetUri: nil, shuffle: true)
                    } label: {
                        Label("Перемешать", systemImage: "shuffle")
                            .font(.subheadline.weight(.semibold))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 12)
                            .background(SpotiTheme.card)
                            .foregroundColor(.white)
                            .clipShape(Capsule())
                    }
                }
            }
            .padding(.vertical, 12)
            .listRowBackground(SpotiTheme.background)
            .listRowSeparator(.hidden)

            if isLoading && tracks.isEmpty {
                HStack {
                    Spacer()
                    ProgressView().tint(SpotiTheme.accent)
                    Spacer()
                }
                .padding(.vertical, 24)
                .listRowBackground(SpotiTheme.background)
            } else {
                ForEach(tracks) { track in
                    TrackRowView(
                        track: track,
                        isCurrent: core.state.track?.uri == track.uri
                    )
                    .contentShape(Rectangle())
                    .onTapGesture {
                        core.playContext(uri: playlist.uri, offsetUri: track.uri, shuffle: nil)
                    }
                    .contextMenu {
                        Button {
                            core.addToQueue(uri: track.uri)
                        } label: {
                            Label("Добавить в очередь", systemImage: "text.badge.plus")
                        }
                    }
                    .listRowBackground(SpotiTheme.background)
                }

                if hasMore {
                    Button {
                        Task { await loadMore() }
                    } label: {
                        HStack {
                            Spacer()
                            if isLoading {
                                ProgressView().tint(SpotiTheme.accent)
                            } else {
                                Text("Загрузить ещё")
                                    .font(.subheadline.weight(.medium))
                                    .foregroundColor(SpotiTheme.accent)
                            }
                            Spacer()
                        }
                        .padding(.vertical, 8)
                    }
                    .listRowBackground(SpotiTheme.background)
                }
            }

            Color.clear
                .frame(height: 84)
                .listRowBackground(SpotiTheme.background)
                .listRowSeparator(.hidden)
        }
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
        .background(SpotiTheme.background)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            if tracks.isEmpty {
                await loadInitial()
            }
        }
    }

    private func loadInitial() async {
        isLoading = true
        defer { isLoading = false }
        if let page = await core.fetchPlaylistTracks(playlistId: playlist.id, offset: 0, limit: 100) {
            tracks = page.items
            hasMore = page.hasMore
        }
    }

    private func loadMore() async {
        guard !isLoading else { return }
        isLoading = true
        defer { isLoading = false }
        if let page = await core.fetchPlaylistTracks(
            playlistId: playlist.id,
            offset: UInt32(tracks.count),
            limit: 100
        ) {
            tracks.append(contentsOf: page.items)
            hasMore = page.hasMore
        }
    }
}

struct TrackRowView: View {
    let track: TrackInfo
    let isCurrent: Bool

    var body: some View {
        HStack(spacing: 12) {
            ArtworkView(urlString: track.artUrl, size: 46, cornerRadius: 5)

            VStack(alignment: .leading, spacing: 3) {
                Text(track.title)
                    .font(.body.weight(isCurrent ? .semibold : .regular))
                    .foregroundColor(isCurrent ? SpotiTheme.accent : .white)
                    .lineLimit(1)

                HStack(spacing: 5) {
                    if track.explicit {
                        Text("E")
                            .font(.system(size: 9, weight: .bold))
                            .padding(.horizontal, 4)
                            .padding(.vertical, 1)
                            .background(Color.white.opacity(0.22))
                            .foregroundColor(.black)
                            .clipShape(RoundedRectangle(cornerRadius: 2))
                    }
                    Text(track.artists)
                        .font(.caption)
                        .foregroundColor(SpotiTheme.textSecondary)
                        .lineLimit(1)
                }
            }

            Spacer()

            Text(SpotiTheme.formatTime(ms: track.durationMs))
                .font(.caption)
                .foregroundColor(SpotiTheme.textSecondary)
                .monospacedDigit()
        }
        .padding(.vertical, 2)
    }
}
