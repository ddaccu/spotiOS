import SwiftUI

@main
struct SpotiOSApp: App {
    @StateObject private var core = SpotiCore()

    var body: some Scene {
        WindowGroup {
            ZStack {
                SpotiTheme.background.ignoresSafeArea()

                if core.state.signedIn {
                    MainTabView()
                        .environmentObject(core)
                } else {
                    OnboardingView()
                        .environmentObject(core)
                }

                if let toast = core.toastMessage {
                    VStack {
                        Spacer()
                        Text(toast)
                            .font(.subheadline.weight(.medium))
                            .foregroundColor(.white)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 10)
                            .background(Color.black.opacity(0.88))
                            .clipShape(Capsule())
                            .overlay(
                                Capsule().stroke(SpotiTheme.accent.opacity(0.6), lineWidth: 1)
                            )
                            .padding(.bottom, 100)
                    }
                    .transition(.move(edge: .bottom).combined(with: .opacity))
                    .animation(.easeInOut(duration: 0.2), value: core.toastMessage)
                }
            }
            .preferredColorScheme(.dark)
            .tint(SpotiTheme.accent)
        }
    }
}
