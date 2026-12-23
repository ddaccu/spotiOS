import SwiftUI

struct SettingsView: View {
    @EnvironmentObject var core: SpotiCore
    @State private var draftSettings: AppSettings = .default
    @State private var didSync = false
    @State private var confirmSignOut = false

    private let cacheOptions: [(String, UInt64)] = [
        ("Выкл", 0),
        ("512 МБ", 512),
        ("1 ГБ", 1024),
        ("2 ГБ", 2048),
        ("3 ГБ", 3072),
        ("4 ГБ", 4096),
        ("5 ГБ", 5120),
    ]

    var body: some View {
        NavigationStack {
            Form {
                // Account Section
                Section("Аккаунт Spotify") {
                    HStack {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(core.state.username.isEmpty ? "Подключено" : core.state.username)
                                .font(.body.weight(.semibold))
                                .foregroundColor(.white)
                            HStack(spacing: 6) {
                                Circle()
                                    .fill(core.state.connected ? SpotiTheme.accent : .orange)
                                    .frame(width: 8, height: 8)
                                Text(core.state.connected ? "Онлайн (работает по Wi-Fi и 4G/5G)" : "Переподключение…")
                                    .font(.caption)
                                    .foregroundColor(SpotiTheme.textSecondary)
                            }
                        }
                        Spacer()
                        Button("Обновить") {
                            core.reconnect()
                        }
                        .font(.caption.weight(.semibold))
                    }

                    Button(role: .destructive) {
                        confirmSignOut = true
                    } label: {
                        Text("Выйти из аккаунта")
                    }
                }
                .listRowBackground(SpotiTheme.surface)

                // Audio Quality & Playback
                Section {
                    Picker("Качество потока", selection: $draftSettings.bitrateKbps) {
                        Text("Обычное (96 kbps)").tag(UInt16(96))
                        Text("Высокое (160 kbps)").tag(UInt16(160))
                        Text("Очень высокое (320 kbps)").tag(UInt16(320))
                    }

                    Toggle("Нормализация громкости", isOn: $draftSettings.normalisation)
                        .tint(SpotiTheme.accent)

                    Toggle("Gapless (без пауз между треками)", isOn: $draftSettings.gapless)
                        .tint(SpotiTheme.accent)

                    Toggle("Автовоспроизведение (Autoplay)", isOn: $draftSettings.autoplay)
                        .tint(SpotiTheme.accent)

                    HStack {
                        Text("Имя устройства")
                        Spacer()
                        TextField("SpotiOS", text: $draftSettings.deviceName)
                            .multilineTextAlignment(.trailing)
                            .foregroundColor(SpotiTheme.textSecondary)
                    }
                } header: {
                    Text("Звук и воспроизведение")
                } footer: {
                    Text("Максимум 320 kbps Ogg Vorbis — ограничение опенсорсного движка librespot (FLAC Lossless в Spotify закрыт проприетарным DRM PlayPlay).")
                }
                .listRowBackground(SpotiTheme.surface)

                // Audio Cache Section
                Section("Кэш аудио (как в Spotifast)") {
                    Picker("Лимит кэша", selection: $draftSettings.cacheLimitMb) {
                        ForEach(cacheOptions, id: \.1) { label, mb in
                            Text(label).tag(mb)
                        }
                    }

                    HStack {
                        Text("Занято на iPhone")
                        Spacer()
                        Text(SpotiTheme.formatBytes(core.state.cacheUsedBytes))
                            .foregroundColor(SpotiTheme.textSecondary)
                            .monospacedDigit()
                    }

                    Button {
                        core.clearCache()
                    } label: {
                        HStack {
                            Image(systemName: "trash")
                            Text("Очистить кэш треков")
                        }
                        .foregroundColor(.orange)
                    }
                }
                .listRowBackground(SpotiTheme.surface)

                // Save Button if changed
                if draftSettings != core.state.settings {
                    Section {
                        Button {
                            core.updateSettings(draftSettings)
                        } label: {
                            Text("Применить настройки")
                                .fontWeight(.semibold)
                                .frame(maxWidth: .infinity)
                                .foregroundColor(SpotiTheme.accent)
                        }
                    }
                    .listRowBackground(SpotiTheme.surface)
                }

                Section("О приложении") {
                    HStack {
                        Text("SpotiOS")
                        Spacer()
                        Text("v0.1.0 (Rust + librespot + APO DSP)")
                            .font(.caption)
                            .foregroundColor(SpotiTheme.textSecondary)
                    }
                }
                .listRowBackground(SpotiTheme.surface)

                Section {
                    Color.clear
                        .frame(height: 84)
                        .listRowBackground(Color.clear)
                }
            }
            .scrollContentBackground(.hidden)
            .background(SpotiTheme.background)
            .navigationTitle("Настройки")
            .onAppear {
                if !didSync {
                    draftSettings = core.state.settings
                    didSync = true
                }
            }
            .confirmationDialog("Выйти из Spotify?", isPresented: $confirmSignOut) {
                Button("Выйти", role: .destructive) {
                    core.signOut()
                }
                Button("Отмена", role: .cancel) {}
            }
        }
    }
}
