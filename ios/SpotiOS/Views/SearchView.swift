import SwiftUI

struct SearchView: View {
    @EnvironmentObject var core: SpotiCore
    @State private var query = ""
    @State private var results: SearchResponse = SearchResponse(tracks: [], playlists: [])
    @State private var isSearching = false
    @State private var hasSearched = false

    var body: some View {
        NavigationStack {
            List {
                if isSearching {
                    HStack {
                        Spacer()
                        ProgressView("Ищем в Spotify…")
                            .tint(SpotiTheme.accent)
                        Spacer()
                    }
                    .padding(.vertical, 32)
                    .listRowBackground(SpotiTheme.background)
                } else if !hasSearched {
                    VStack(spacing: 10) {
                        Image(systemName: "magnifyingglass")
                            .font(.system(size: 38))
                            .foregroundColor(SpotiTheme.textSecondary)
                        Text("Ищите треки, артистов, плейлисты\nили вставьте ссылку open.spotify.com")
                            .font(.subheadline)
                            .foregroundColor(SpotiTheme.textSecondary)
                            .multilineTextAlignment(.center)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 60)
                    .listRowBackground(SpotiTheme.background)
                    .listRowSeparator(.hidden)
                } else if results.tracks.isEmpty && results.playlists.isEmpty {
                    Text("Ничего не найдено по запросу «\(query)»")
                        .font(.subheadline)
                        .foregroundColor(SpotiTheme.textSecondary)
                        .listRowBackground(SpotiTheme.background)
                } else {
                    if !results.tracks.isEmpty {
                        Section {
                            ForEach(Array(results.tracks.enumerated()), id: \.element.uri) { index, track in
                                TrackRowView(
                                    track: track,
                                    isCurrent: core.state.track?.uri == track.uri
                                )
                                .contentShape(Rectangle())
                                .onTapGesture {
                                    core.playTracks(
                                        uris: results.tracks.map(\.uri),
                                        offsetIndex: UInt32(index),
                                        shuffle: false
                                    )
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
                        } header: {
                            Text("Треки").foregroundColor(.white)
                        }
                    }

                    if !results.playlists.isEmpty {
                        Section {
                            ForEach(results.playlists) { playlist in
                                NavigationLink {
                                    PlaylistDetailView(playlist: playlist)
                                } label: {
                                    HStack(spacing: 12) {
                                        ArtworkView(urlString: playlist.artUrl, size: 50, cornerRadius: 6)
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(playlist.name)
                                                .font(.body.weight(.medium))
                                                .foregroundColor(.white)
                                                .lineLimit(1)
                                            Text(playlist.owner)
                                                .font(.caption)
                                                .foregroundColor(SpotiTheme.textSecondary)
                                                .lineLimit(1)
                                        }
                                    }
                                }
                                .listRowBackground(SpotiTheme.background)
                            }
                        } header: {
                            Text("Плейлисты").foregroundColor(.white)
                        }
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
            .navigationTitle("Поиск")
            .searchable(text: $query, prompt: "Трек, артист или ссылка Spotify")
            .onSubmit(of: .search) {
                Task { await runSearch() }
            }
        }
    }

    private func runSearch() async {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return }
        isSearching = true
        hasSearched = true
        defer { isSearching = false }
        if let res = await core.search(query: q) {
            results = res
        }
    }
}
