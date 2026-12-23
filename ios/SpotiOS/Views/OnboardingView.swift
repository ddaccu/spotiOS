import SafariServices
import SwiftUI

struct SafariView: UIViewControllerRepresentable {
    let url: URL
    func makeUIViewController(context: Context) -> SFSafariViewController {
        let vc = SFSafariViewController(url: url)
        vc.preferredBarTintColor = UIColor(red: 0.07, green: 0.07, blue: 0.07, alpha: 1)
        vc.preferredControlTintColor = UIColor(red: 0.11, green: 0.73, blue: 0.33, alpha: 1)
        return vc
    }
    func updateUIViewController(_ uiViewController: SFSafariViewController, context: Context) {}
}

struct OnboardingView: View {
    @EnvironmentObject var core: SpotiCore

    var body: some View {
        ScrollView {
            VStack(spacing: 24) {
                Spacer(minLength: 28)

                // Brand Header
                VStack(spacing: 12) {
                    ZStack {
                        Circle()
                            .fill(SpotiTheme.accent.opacity(0.16))
                            .frame(width: 88, height: 88)
                        Image(systemName: "waveform.circle.fill")
                            .font(.system(size: 56))
                            .foregroundColor(SpotiTheme.accent)
                    }

                    Text("SpotiOS")
                        .font(.system(size: 34, weight: .bold))
                        .foregroundColor(.white)

                    Text("Клиент Spotify на Rust с параметрическим\nэквалайзером Equalizer APO и свапом каналов")
                        .font(.subheadline)
                        .foregroundColor(SpotiTheme.textSecondary)
                        .multilineTextAlignment(.center)
                }

                if let error = core.state.error, !error.isEmpty {
                    HStack(spacing: 10) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundColor(.orange)
                        Text(error)
                            .font(.footnote)
                            .foregroundColor(.white)
                    }
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.orange.opacity(0.18))
                    .clipShape(RoundedRectangle(cornerRadius: 12))
                }

                // Option 1: One-time Spotify Connect local pairing (like desktop)
                VStack(alignment: .leading, spacing: 14) {
                    HStack {
                        Image(systemName: "hifispeaker.2.fill")
                            .foregroundColor(SpotiTheme.accent)
                        Text("Способ 1: По локальной сети (Spotify Connect)")
                            .font(.headline)
                            .foregroundColor(.white)
                    }

                    Text("Один раз подключите «\(core.state.settings.deviceName)» в списке устройств официального Spotify по Wi-Fi. После этого SpotiOS сохранит доступ и будет работать самостоятельно везде — даже по 4G/5G на улице без открытого Spotify.")
                        .font(.caption)
                        .foregroundColor(SpotiTheme.textSecondary)

                    if core.state.pairingActive {
                        VStack(spacing: 10) {
                            HStack(spacing: 10) {
                                ProgressView()
                                    .tint(SpotiTheme.accent)
                                Text("Ждём подключения в Spotify…")
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundColor(SpotiTheme.accent)
                            }

                            Text("Откройте Spotify (на этом iPhone или на ПК в той же Wi-Fi сети) → «Устройства» → выберите «\(core.state.settings.deviceName)».")
                                .font(.caption)
                                .foregroundColor(.white.opacity(0.85))
                                .multilineTextAlignment(.center)

                            Button("Отменить ожидание") {
                                core.stopLocalPairing()
                            }
                            .font(.footnote.weight(.medium))
                            .foregroundColor(SpotiTheme.textSecondary)
                            .padding(.top, 4)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(14)
                        .background(SpotiTheme.accent.opacity(0.12))
                        .clipShape(RoundedRectangle(cornerRadius: 12))
                    } else {
                        Button {
                            core.startLocalPairing()
                        } label: {
                            HStack {
                                Image(systemName: "antenna.radiowaves.left.and.right")
                                Text("Подключить через Spotify Connect")
                                    .fontWeight(.semibold)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 14)
                            .background(SpotiTheme.accent)
                            .foregroundColor(.black)
                            .clipShape(Capsule())
                        }
                    }
                }
                .padding(18)
                .background(SpotiTheme.surface)
                .clipShape(RoundedRectangle(cornerRadius: 18))

                // Option 2: Direct Safari OAuth PKCE
                VStack(alignment: .leading, spacing: 14) {
                    HStack {
                        Image(systemName: "safari.fill")
                            .foregroundColor(.white)
                        Text("Способ 2: Вход через браузер Spotify")
                            .font(.headline)
                            .foregroundColor(.white)
                    }

                    Text("Работает без Wi-Fi и второго устройства — прямо по мобильному интернету. После входа данные также сохранятся на телефоне.")
                        .font(.caption)
                        .foregroundColor(SpotiTheme.textSecondary)

                    Button {
                        core.startOAuthLogin()
                    } label: {
                        HStack {
                            Image(systemName: "person.badge.key.fill")
                            Text("Войти через аккаунт Spotify")
                                .fontWeight(.semibold)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 14)
                        .background(SpotiTheme.card)
                        .foregroundColor(.white)
                        .clipShape(Capsule())
                        .overlay(Capsule().stroke(Color.white.opacity(0.2), lineWidth: 1))
                    }
                }
                .padding(18)
                .background(SpotiTheme.surface)
                .clipShape(RoundedRectangle(cornerRadius: 18))

                Text("Требуется активная подписка Spotify Premium.")
                    .font(.caption2)
                    .foregroundColor(SpotiTheme.textSecondary)
                    .padding(.top, 4)
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 32)
        }
        .background(SpotiTheme.background.ignoresSafeArea())
        .sheet(isPresented: Binding(
            get: { core.oauthBrowserURL != nil },
            set: { if !$0 { core.cancelOAuthLogin() } }
        )) {
            if let url = core.oauthBrowserURL {
                SafariView(url: url)
                    .ignoresSafeArea()
            }
        }
    }
}
