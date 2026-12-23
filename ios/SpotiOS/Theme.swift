import SwiftUI

enum SpotiTheme {
    static let background = Color(red: 0.071, green: 0.071, blue: 0.071)       // #121212
    static let surface = Color(red: 0.105, green: 0.105, blue: 0.105)          // #1B1B1B
    static let card = Color(red: 0.145, green: 0.145, blue: 0.145)             // #252525
    static let accent = Color(red: 0.114, green: 0.725, blue: 0.329)           // #1DB954
    static let textPrimary = Color.white
    static let textSecondary = Color(white: 0.68)
    static let danger = Color(red: 0.92, green: 0.30, blue: 0.30)

    static func formatTime(ms: UInt32) -> String {
        let totalSeconds = Int(ms) / 1000
        let mins = totalSeconds / 60
        let secs = totalSeconds % 60
        return String(format: "%d:%02d", mins, secs)
    }

    static func formatBytes(_ bytes: UInt64) -> String {
        if bytes < 1024 * 1024 {
            return String(format: "%.1f КБ", Double(bytes) / 1024.0)
        } else if bytes < 1024 * 1024 * 1024 {
            return String(format: "%.1f МБ", Double(bytes) / (1024.0 * 1024.0))
        } else {
            return String(format: "%.2f ГБ", Double(bytes) / (1024.0 * 1024.0 * 1024.0))
        }
    }
}

struct ArtworkView: View {
    let urlString: String?
    let size: CGFloat
    var cornerRadius: CGFloat = 6

    var body: some View {
        Group {
            if let urlString, let url = URL(string: urlString) {
                AsyncImage(url: url) { phase in
                    switch phase {
                    case .success(let image):
                        image
                            .resizable()
                            .aspectRatio(contentMode: .fill)
                    default:
                        placeholder
                    }
                }
            } else {
                placeholder
            }
        }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
    }

    private var placeholder: some View {
        ZStack {
            SpotiTheme.card
            Image(systemName: "music.note")
                .font(.system(size: size * 0.36))
                .foregroundColor(SpotiTheme.textSecondary)
        }
    }
}
