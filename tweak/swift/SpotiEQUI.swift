import Foundation
import SwiftUI
import UIKit
import UniformTypeIdentifiers

// MARK: - Data Models (Matches Rust serde schema in tweak/rust/src/lib.rs)

enum EQFilterKind: String, Codable, CaseIterable, Identifiable {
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
        case .lowShelf: return "LSC"
        case .highShelf: return "HSC"
        case .lowPass: return "LP"
        case .highPass: return "HP"
        case .notch: return "NO"
        case .allPass: return "AP"
        }
    }

    var title: String {
        switch self {
        case .peaking: return "Peaking (PK)"
        case .lowShelf: return "Low Shelf (LSC)"
        case .highShelf: return "High Shelf (HSC)"
        case .lowPass: return "Low Pass (LP)"
        case .highPass: return "High Pass (HP)"
        case .notch: return "Notch (NO)"
        case .allPass: return "All Pass (AP)"
        }
    }

    var usesGain: Bool {
        switch self {
        case .peaking, .lowShelf, .highShelf: return true
        default: return false
        }
    }
}

enum EQChannelTarget: String, Codable, CaseIterable, Identifiable {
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

struct EQBand: Codable, Identifiable, Equatable {
    var enabled: Bool
    var kind: EQFilterKind
    var freq_hz: Double
    var gain_db: Double
    var q: Double
    var channel: EQChannelTarget

    var id: String {
        "\(kind.rawValue)-\(Int(freq_hz.rounded()))-\(channel.rawValue)-\(Int((gain_db * 10).rounded()))-\(Int((q * 100).rounded()))"
    }
}

struct EQDspConfig: Codable, Equatable {
    var enabled: Bool
    var swap_channels: Bool
    var mono: Bool
    var balance: Double
    var preamp_db: Double
    var limiter_enabled: Bool
    var bands: [EQBand]
    var active_preset_name: String?
    var raw_apo_text: String

    static let fallback = EQDspConfig(
        enabled: true,
        swap_channels: false,
        mono: false,
        balance: 0.0,
        preamp_db: 0.0,
        limiter_enabled: true,
        bands: [],
        active_preset_name: "Flat",
        raw_apo_text: ""
    )
}

struct EQSavedPreset: Codable, Identifiable, Equatable {
    var id: String
    var name: String
    var raw_apo_text: String
}

struct EQApoParseResult: Codable {
    var preamp_db: Double
    var swap_channels_directive: Bool?
    var bands: [EQBand]
    var warnings: [String]
}

struct EQTweakSnapshot: Codable {
    var dsp: EQDspConfig
    var presets: [EQSavedPreset]
    var frames_processed: UInt64
    var sample_rate: UInt32
    var format_code: UInt32
    var hook_code: UInt32
}

// MARK: - Store

@MainActor
final class SpotiEQStore: ObservableObject {
    static let shared = SpotiEQStore()

    @Published var config: EQDspConfig = .fallback
    @Published var presets: [EQSavedPreset] = []
    @Published var framesProcessed: UInt64 = 0
    @Published var sampleRate: UInt32 = 44_100
    @Published var formatCode: UInt32 = 0
    @Published var hookCode: UInt32 = 0
    @Published var curveDb: [Double] = Array(repeating: 0, count: 72)
    @Published var statusBanner: String?

    let curveFreqs: [Double] = {
        let count = 72
        let minLog = log10(20.0)
        let maxLog = log10(20_000.0)
        return (0..<count).map { i in
            let t = Double(i) / Double(count - 1)
            return pow(10.0, minLog + t * (maxLog - minLog))
        }
    }()

    private var previousFrames: UInt64 = 0
    @Published var isStreamingAudio: Bool = false

    private init() {
        refreshFromCore()
    }

    func refreshFromCore() {
        guard let ptr = spotieq_get_snapshot() else { return }
        defer { spotieq_free_string(ptr) }
        let json = String(cString: ptr)
        guard let data = json.data(using: .utf8),
              let snap = try? JSONDecoder().decode(EQTweakSnapshot.self, from: data) else {
            return
        }
        if config != snap.dsp {
            config = snap.dsp
        }
        if presets != snap.presets {
            presets = snap.presets
        }
        isStreamingAudio = snap.frames_processed > previousFrames
        previousFrames = snap.frames_processed
        framesProcessed = snap.frames_processed
        sampleRate = snap.sample_rate
        formatCode = snap.format_code
        hookCode = snap.hook_code
        recomputeCurve()
        SpotiEQOverlayManager.shared.updatePillAppearance(
            enabled: config.enabled,
            swap: config.swap_channels,
            activeAudio: isStreamingAudio
        )
    }

    func pollStatsOnly() {
        guard let ptr = spotieq_get_snapshot() else { return }
        defer { spotieq_free_string(ptr) }
        let json = String(cString: ptr)
        guard let data = json.data(using: .utf8),
              let snap = try? JSONDecoder().decode(EQTweakSnapshot.self, from: data) else {
            return
        }
        isStreamingAudio = snap.frames_processed > previousFrames
        previousFrames = snap.frames_processed
        framesProcessed = snap.frames_processed
        sampleRate = snap.sample_rate
        formatCode = snap.format_code
        hookCode = snap.hook_code
        SpotiEQOverlayManager.shared.updatePillAppearance(
            enabled: config.enabled,
            swap: config.swap_channels,
            activeAudio: isStreamingAudio
        )
    }

    func commitConfig(_ updated: EQDspConfig) {
        config = updated
        if let data = try? JSONEncoder().encode(updated),
           let json = String(data: data, encoding: .utf8) {
            _ = json.withCString { spotieq_set_config($0) }
        }
        recomputeCurve()
        SpotiEQOverlayManager.shared.updatePillAppearance(
            enabled: config.enabled,
            swap: config.swap_channels,
            activeAudio: isStreamingAudio
        )
    }

    func applyApoText(name: String, text: String, saveAsPreset: Bool) {
        let resultJson: String = name.withCString { namePtr in
            text.withCString { textPtr in
                guard let resPtr = spotieq_apply_apo_text(namePtr, textPtr) else { return "{}" }
                defer { spotieq_free_string(resPtr) }
                return String(cString: resPtr)
            }
        }
        if saveAsPreset {
            let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
            let presetName = trimmed.isEmpty ? "Imported EQ" : trimmed
            let id = "user-\(Int(Date().timeIntervalSince1970))"
            id.withCString { idPtr in
                presetName.withCString { nPtr in
                    text.withCString { tPtr in
                        spotieq_save_preset(idPtr, nPtr, tPtr)
                    }
                }
            }
        }
        refreshFromCore()
        if let data = resultJson.data(using: .utf8),
           let parsed = try? JSONDecoder().decode(EQApoParseResult.self, from: data) {
            let swapNote = parsed.swap_channels_directive == true ? " · L↔R" : ""
            statusBanner = "Загружено полос: \(parsed.bands.count), Preamp \(String(format: "%.1f", parsed.preamp_db)) dB\(swapNote)"
        }
    }

    func deletePreset(id: String) {
        id.withCString { spotieq_delete_preset($0) }
        refreshFromCore()
    }

    func formattedApoText() -> String {
        guard let ptr = spotieq_format_apo_text() else { return "" }
        defer { spotieq_free_string(ptr) }
        return String(cString: ptr)
    }

    func recomputeCurve() {
        var out = Array(repeating: 0.0, count: curveFreqs.count)
        curveFreqs.withUnsafeBufferPointer { fPtr in
            out.withUnsafeMutableBufferPointer { oPtr in
                guard let fBase = fPtr.baseAddress, let oBase = oPtr.baseAddress else { return }
                spotieq_eval_curve(fBase, oBase, fPtr.count)
            }
        }
        curveDb = out
    }

    var hookDescription: String {
        switch hookCode {
        case 1: return "RemoteIO Callback"
        case 2: return "AUGraph / Node"
        case 3: return "RemoteIO Notify"
        case 4: return "AudioQueue"
        case 5: return "AVAudioEngine"
        default: return "Ожидание аудио…"
        }
    }

    var formatDescription: String {
        switch formatCode {
        case 1: return "Float32 Planar"
        case 2: return "Float32 Interleaved"
        case 3: return "Int16 Interleaved"
        case 4: return "Int16 Planar"
        case 5: return "Int32 / 24-bit Planar"
        case 6: return "Int32 / 24-bit Interleaved"
        default: return "—"
        }
    }
}

// MARK: - Text File Decoding Helper (Windows UTF-8 / UTF-16 / CP1251)

private func decodePresetFile(url: URL) throws -> String {
    let accessed = url.startAccessingSecurityScopedResource()
    defer {
        if accessed {
            url.stopAccessingSecurityScopedResource()
        }
    }
    let data = try Data(contentsOf: url)
    let encodings: [String.Encoding] = [
        .utf8,
        .utf16,
        .utf16LittleEndian,
        .utf16BigEndian,
        .windowsCP1251,
        .isoLatin1,
    ]
    for enc in encodings {
        if var str = String(data: data, encoding: enc), !str.isEmpty {
            if str.hasPrefix("\u{FEFF}") {
                str.removeFirst()
            }
            return str
        }
    }
    return String(decoding: data, as: UTF8.self)
}

// MARK: - Theme Colors

private enum EQTheme {
    static let bg = Color(red: 0.07, green: 0.07, blue: 0.08)
    static let card = Color(red: 0.13, green: 0.13, blue: 0.15)
    static let accent = Color(red: 0.11, green: 0.73, blue: 0.33)
    static let amber = Color(red: 0.96, green: 0.65, blue: 0.14)
    static let secondary = Color(white: 0.66)
}

// MARK: - Frequency Response Graph

private struct EQCurveView: View {
    let freqs: [Double]
    let dbValues: [Double]
    let enabled: Bool

    var body: some View {
        GeometryReader { geo in
            let w = geo.size.width
            let h = geo.size.height
            let minDb: Double = -15
            let maxDb: Double = 15

            ZStack {
                RoundedRectangle(cornerRadius: 12)
                    .fill(Color.black.opacity(0.45))

                // Horizontal dB grid lines
                ForEach([-12, -6, 0, 6, 12], id: \.self) { db in
                    let y = yPos(db: Double(db), minDb: minDb, maxDb: maxDb, height: h)
                    Path { p in
                        p.move(to: CGPoint(x: 0, y: y))
                        p.addLine(to: CGPoint(x: w, y: y))
                    }
                    .stroke(
                        db == 0 ? Color.white.opacity(0.28) : Color.white.opacity(0.08),
                        style: StrokeStyle(lineWidth: db == 0 ? 1 : 0.7, dash: db == 0 ? [] : [3, 4])
                    )
                }

                // Vertical frequency markers
                ForEach([50.0, 200.0, 1000.0, 5000.0, 15000.0], id: \.self) { hz in
                    let x = xPos(hz: hz, width: w)
                    Path { p in
                        p.move(to: CGPoint(x: x, y: 0))
                        p.addLine(to: CGPoint(x: x, y: h))
                    }
                    .stroke(Color.white.opacity(0.07), lineWidth: 0.7)
                }

                if freqs.count == dbValues.count && freqs.count > 1 {
                    let curvePath = Path { p in
                        for i in 0..<freqs.count {
                            let pt = CGPoint(
                                x: xPos(hz: freqs[i], width: w),
                                y: yPos(db: dbValues[i], minDb: minDb, maxDb: maxDb, height: h)
                            )
                            if i == 0 {
                                p.move(to: pt)
                            } else {
                                p.addLine(to: pt)
                            }
                        }
                    }

                    curvePath
                        .stroke(
                            enabled ? EQTheme.accent : Color.gray,
                            style: StrokeStyle(lineWidth: 2.2, lineCap: .round, lineJoin: .round)
                        )
                }

                // Axis labels
                VStack {
                    HStack {
                        Text("+15 dB")
                        Spacer()
                        Text(enabled ? "EQ ON" : "BYPASS")
                            .foregroundColor(enabled ? EQTheme.accent : EQTheme.secondary)
                    }
                    Spacer()
                    HStack {
                        Text("20Hz")
                        Spacer()
                        Text("100Hz")
                        Spacer()
                        Text("1kHz")
                        Spacer()
                        Text("10kHz")
                        Spacer()
                        Text("20kHz")
                    }
                }
                .font(.system(size: 10, weight: .medium, design: .monospaced))
                .foregroundColor(EQTheme.secondary)
                .padding(8)
            }
        }
        .frame(height: 150)
    }

    private func xPos(hz: Double, width: CGFloat) -> CGFloat {
        let minLog = log10(20.0)
        let maxLog = log10(20_000.0)
        let t = (log10(max(20.0, min(20_000.0, hz))) - minLog) / (maxLog - minLog)
        return CGFloat(t) * width
    }

    private func yPos(db: Double, minDb: Double, maxDb: Double, height: CGFloat) -> CGFloat {
        let clamped = max(minDb, min(maxDb, db))
        let t = (clamped - minDb) / (maxDb - minDb)
        return height * (1.0 - CGFloat(t))
    }
}

// MARK: - Main Sheet UI

struct SpotiEQSheetView: View {
    @ObservedObject private var store = SpotiEQStore.shared
    let onDismiss: () -> Void

    @State private var showFileImporter = false
    @State private var showApoEditor = false
    @State private var apoEditorName = ""
    @State private var apoEditorText = ""
    @State private var editingBandIndex: Int?
    @State private var importError: String?

    private let pollTimer = Timer.publish(every: 0.5, on: .main, in: .common).autoconnect()

    var body: some View {
        NavigationView {
            ScrollView {
                VStack(spacing: 14) {
                    liveHookCard
                    EQCurveView(
                        freqs: store.curveFreqs,
                        dbValues: store.curveDb,
                        enabled: store.config.enabled
                    )
                    masterControlsCard
                    importAndPresetsCard
                    bandsCard
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
            }
            .background(EQTheme.bg.ignoresSafeArea())
            .navigationTitle("SpotiEQ")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button("Готово") {
                        onDismiss()
                    }
                    .foregroundColor(EQTheme.accent)
                    .fontWeight(.semibold)
                }
            }
        }
        .preferredColorScheme(.dark)
        .onAppear {
            store.refreshFromCore()
        }
        .onReceive(pollTimer) { _ in
            store.pollStatsOnly()
        }
        .fileImporter(
            isPresented: $showFileImporter,
            allowedContentTypes: [.plainText, .text, .data],
            allowsMultipleSelection: false
        ) { result in
            switch result {
            case .success(let urls):
                guard let url = urls.first else { return }
                do {
                    let content = try decodePresetFile(url: url)
                    let baseName = url.deletingPathExtension().lastPathComponent
                    store.applyApoText(name: baseName, text: content, saveAsPreset: true)
                    importError = nil
                } catch {
                    importError = "Ошибка чтения файла: \(error.localizedDescription)"
                }
            case .failure(let error):
                importError = error.localizedDescription
            }
        }
        .sheet(isPresented: $showApoEditor) {
            ApoTextEditorSheet(
                presetName: $apoEditorName,
                rawText: $apoEditorText,
                onApply: { savePreset in
                    store.applyApoText(name: apoEditorName, text: apoEditorText, saveAsPreset: savePreset)
                    showApoEditor = false
                },
                onCancel: {
                    showApoEditor = false
                }
            )
        }
        .sheet(isPresented: Binding(
            get: { editingBandIndex != nil },
            set: { if !$0 { editingBandIndex = nil } }
        )) {
            if let idx = editingBandIndex, idx < store.config.bands.count {
                BandEditorSheet(
                    band: store.config.bands[idx],
                    onSave: { updatedBand in
                        var cfg = store.config
                        cfg.bands[idx] = updatedBand
                        cfg.active_preset_name = "Custom"
                        store.commitConfig(cfg)
                        editingBandIndex = nil
                    },
                    onDelete: {
                        var cfg = store.config
                        cfg.bands.remove(at: idx)
                        cfg.active_preset_name = "Custom"
                        store.commitConfig(cfg)
                        editingBandIndex = nil
                    },
                    onCancel: {
                        editingBandIndex = nil
                    }
                )
            }
        }
    }

    // MARK: - Live Audio Telemetry Card

    private var liveHookCard: some View {
        HStack(spacing: 12) {
            Circle()
                .fill(store.isStreamingAudio ? EQTheme.accent : (store.hookCode > 0 ? EQTheme.amber : Color.gray))
                .frame(width: 10, height: 10)

            VStack(alignment: .leading, spacing: 2) {
                Text(store.isStreamingAudio ? "Поток перехвачен · DSP активен" : store.hookDescription)
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundColor(.white)
                Text("\(store.sampleRate) Hz · \(store.formatDescription) · \(store.hookDescription)")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundColor(EQTheme.secondary)
                    .lineLimit(1)
            }
            Spacer()
            if store.framesProcessed > 0 {
                Text(formatFrames(store.framesProcessed))
                    .font(.system(size: 11, weight: .medium, design: .monospaced))
                    .foregroundColor(EQTheme.accent)
            }
        }
        .padding(12)
        .background(EQTheme.card)
        .cornerRadius(12)
    }

    // MARK: - Master Controls Card

    private var masterControlsCard: some View {
        VStack(spacing: 12) {
            Toggle(isOn: Binding(
                get: { store.config.enabled },
                set: { val in
                    var cfg = store.config
                    cfg.enabled = val
                    store.commitConfig(cfg)
                }
            )) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Параметрический EQ")
                        .font(.system(size: 15, weight: .semibold))
                    Text(store.config.active_preset_name ?? "Custom")
                        .font(.system(size: 12))
                        .foregroundColor(EQTheme.secondary)
                }
            }
            .tint(EQTheme.accent)

            Divider().background(Color.white.opacity(0.1))

            Toggle(isOn: Binding(
                get: { store.config.swap_channels },
                set: { val in
                    var cfg = store.config
                    cfg.swap_channels = val
                    store.commitConfig(cfg)
                }
            )) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Поменять каналы местами (L ↔ R)")
                        .font(.system(size: 15, weight: .semibold))
                    Text("Работает всегда, даже при выключенном EQ")
                        .font(.system(size: 11))
                        .foregroundColor(EQTheme.secondary)
                }
            }
            .tint(EQTheme.amber)

            Divider().background(Color.white.opacity(0.1))

            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text("Preamp")
                        .font(.system(size: 14, weight: .medium))
                    Spacer()
                    Text(String(format: "%+.1f dB", store.config.preamp_db))
                        .font(.system(size: 13, weight: .semibold, design: .monospaced))
                        .foregroundColor(EQTheme.accent)
                }
                Slider(
                    value: Binding(
                        get: { store.config.preamp_db },
                        set: { val in
                            var cfg = store.config
                            cfg.preamp_db = (val * 2).rounded() / 2
                            store.commitConfig(cfg)
                        }
                    ),
                    in: -18...12,
                    step: 0.5
                )
                .tint(EQTheme.accent)
            }

            Divider().background(Color.white.opacity(0.1))

            HStack {
                Toggle("Soft-Knee Лимитер", isOn: Binding(
                    get: { store.config.limiter_enabled },
                    set: { val in
                        var cfg = store.config
                        cfg.limiter_enabled = val
                        store.commitConfig(cfg)
                    }
                ))
                .font(.system(size: 14))
                .tint(EQTheme.accent)
            }

            Toggle("Моно (L+R)", isOn: Binding(
                get: { store.config.mono },
                set: { val in
                    var cfg = store.config
                    cfg.mono = val
                    store.commitConfig(cfg)
                }
            ))
            .font(.system(size: 14))
            .tint(EQTheme.accent)
        }
        .padding(14)
        .background(EQTheme.card)
        .cornerRadius(14)
    }

    // MARK: - Equalizer APO Import & Presets

    private var importAndPresetsCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Пресеты Equalizer APO (.txt)")
                .font(.system(size: 15, weight: .semibold))

            HStack(spacing: 10) {
                Button {
                    showFileImporter = true
                } label: {
                    Label("Импорт .txt", systemImage: "doc.badge.plus")
                        .font(.system(size: 13, weight: .semibold))
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 10)
                        .background(EQTheme.accent)
                        .foregroundColor(.black)
                        .cornerRadius(10)
                }

                Button {
                    apoEditorName = store.config.active_preset_name ?? "Мой пресет"
                    apoEditorText = store.formattedApoText()
                    showApoEditor = true
                } label: {
                    Label("Текст APO", systemImage: "text.alignleft")
                        .font(.system(size: 13, weight: .semibold))
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 10)
                        .background(Color.white.opacity(0.12))
                        .foregroundColor(.white)
                        .cornerRadius(10)
                }
            }

            if let banner = store.statusBanner {
                Text(banner)
                    .font(.system(size: 12))
                    .foregroundColor(EQTheme.accent)
            }
            if let err = importError {
                Text(err)
                    .font(.system(size: 12))
                    .foregroundColor(.red)
            }

            VStack(spacing: 8) {
                ForEach(store.presets) { preset in
                    HStack {
                        Button {
                            store.applyApoText(name: preset.name, text: preset.raw_apo_text, saveAsPreset: false)
                        } label: {
                            HStack {
                                Image(systemName: store.config.active_preset_name == preset.name ? "checkmark.circle.fill" : "slider.horizontal.3")
                                    .foregroundColor(store.config.active_preset_name == preset.name ? EQTheme.accent : EQTheme.secondary)
                                Text(preset.name)
                                    .font(.system(size: 14, weight: .medium))
                                    .foregroundColor(.white)
                                Spacer()
                            }
                            .contentShape(Rectangle())
                        }
                        if preset.id.hasPrefix("user-") {
                            Button {
                                store.deletePreset(id: preset.id)
                            } label: {
                                Image(systemName: "trash")
                                    .font(.system(size: 13))
                                    .foregroundColor(.red.opacity(0.85))
                                    .padding(6)
                            }
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(Color.black.opacity(0.28))
                    .cornerRadius(9)
                }
            }
        }
        .padding(14)
        .background(EQTheme.card)
        .cornerRadius(14)
    }

    // MARK: - Parametric Bands

    private var bandsCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Полосы (\(store.config.bands.count))")
                    .font(.system(size: 15, weight: .semibold))
                Spacer()
                Button {
                    var cfg = store.config
                    cfg.bands.append(EQBand(
                        enabled: true,
                        kind: .peaking,
                        freq_hz: 1000,
                        gain_db: 0.0,
                        q: 1.41,
                        channel: .both
                    ))
                    cfg.active_preset_name = "Custom"
                    store.commitConfig(cfg)
                    editingBandIndex = cfg.bands.count - 1
                } label: {
                    Label("Добавить", systemImage: "plus.circle.fill")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundColor(EQTheme.accent)
                }
            }

            if store.config.bands.isEmpty {
                Text("Нет активных фильтров. Загрузите .txt файл Equalizer APO или добавьте полосу вручную.")
                    .font(.system(size: 12))
                    .foregroundColor(EQTheme.secondary)
                    .padding(.vertical, 6)
            } else {
                ForEach(Array(store.config.bands.enumerated()), id: \.offset) { idx, band in
                    HStack(spacing: 10) {
                        Button {
                            var cfg = store.config
                            cfg.bands[idx].enabled.toggle()
                            store.commitConfig(cfg)
                        } label: {
                            Image(systemName: band.enabled ? "checkmark.circle.fill" : "circle")
                                .foregroundColor(band.enabled ? EQTheme.accent : EQTheme.secondary)
                        }

                        Button {
                            editingBandIndex = idx
                        } label: {
                            HStack {
                                Text(band.kind.shortLabel)
                                    .font(.system(size: 11, weight: .bold, design: .monospaced))
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 3)
                                    .background(Color.white.opacity(0.12))
                                    .cornerRadius(5)

                                Text("\(Int(band.freq_hz.rounded())) Hz")
                                    .font(.system(size: 13, weight: .semibold, design: .monospaced))

                                Spacer()

                                if band.kind.usesGain {
                                    Text(String(format: "%+.1f dB", band.gain_db))
                                        .font(.system(size: 13, weight: .semibold, design: .monospaced))
                                        .foregroundColor(band.gain_db >= 0 ? EQTheme.accent : EQTheme.amber)
                                }

                                Text(String(format: "Q %.2f", band.q))
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundColor(EQTheme.secondary)

                                if band.channel != .both {
                                    Text(band.channel.label)
                                        .font(.system(size: 10, weight: .bold))
                                        .padding(.horizontal, 4)
                                        .padding(.vertical, 2)
                                        .background(EQTheme.amber.opacity(0.25))
                                        .cornerRadius(4)
                                }
                            }
                            .foregroundColor(band.enabled ? .white : EQTheme.secondary)
                            .contentShape(Rectangle())
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(Color.black.opacity(0.25))
                    .cornerRadius(9)
                }
            }
        }
        .padding(14)
        .background(EQTheme.card)
        .cornerRadius(14)
    }

    private func formatFrames(_ frames: UInt64) -> String {
        if frames >= 1_000_000 {
            return String(format: "%.1fM", Double(frames) / 1_000_000.0)
        } else if frames >= 1_000 {
            return String(format: "%.1fk", Double(frames) / 1_000.0)
        }
        return "\(frames)"
    }
}

// MARK: - Equalizer APO Text Editor Sheet

private struct ApoTextEditorSheet: View {
    @Binding var presetName: String
    @Binding var rawText: String
    let onApply: (Bool) -> Void
    let onCancel: () -> Void

    var body: some View {
        NavigationView {
            VStack(spacing: 12) {
                TextField("Название пресета", text: $presetName)
                    .textFieldStyle(.roundedBorder)

                TextEditor(text: $rawText)
                    .font(.system(size: 12, design: .monospaced))
                    .padding(6)
                    .background(Color.black.opacity(0.4))
                    .cornerRadius(10)

                HStack(spacing: 10) {
                    Button {
                        UIPasteboard.general.string = rawText
                    } label: {
                        Label("Копировать", systemImage: "doc.on.doc")
                            .font(.system(size: 13, weight: .semibold))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 10)
                            .background(Color.white.opacity(0.12))
                            .foregroundColor(.white)
                            .cornerRadius(10)
                    }

                    Button {
                        if let pasted = UIPasteboard.general.string {
                            rawText = pasted
                        }
                    } label: {
                        Label("Вставить", systemImage: "doc.on.clipboard")
                            .font(.system(size: 13, weight: .semibold))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 10)
                            .background(Color.white.opacity(0.12))
                            .foregroundColor(.white)
                            .cornerRadius(10)
                    }
                }

                HStack(spacing: 10) {
                    Button {
                        onApply(false)
                    } label: {
                        Text("Применить")
                            .font(.system(size: 14, weight: .semibold))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 12)
                            .background(Color.white.opacity(0.16))
                            .foregroundColor(.white)
                            .cornerRadius(10)
                    }

                    Button {
                        onApply(true)
                    } label: {
                        Text("Сохранить и применить")
                            .font(.system(size: 14, weight: .semibold))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 12)
                            .background(EQTheme.accent)
                            .foregroundColor(.black)
                            .cornerRadius(10)
                    }
                }
            }
            .padding(16)
            .background(EQTheme.bg.ignoresSafeArea())
            .navigationTitle("Equalizer APO")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Отмена", action: onCancel)
                }
            }
        }
        .preferredColorScheme(.dark)
    }
}

// MARK: - Single Band Editor Sheet

private struct BandEditorSheet: View {
    @State var band: EQBand
    let onSave: (EQBand) -> Void
    let onDelete: () -> Void
    let onCancel: () -> Void

    var body: some View {
        NavigationView {
            Form {
                Section("Тип и канал") {
                    Picker("Фильтр", selection: $band.kind) {
                        ForEach(EQFilterKind.allCases) { k in
                            Text(k.title).tag(k)
                        }
                    }
                    Picker("Канал", selection: $band.channel) {
                        ForEach(EQChannelTarget.allCases) { c in
                            Text(c.label).tag(c)
                        }
                    }
                    .pickerStyle(.segmented)
                }

                Section("Параметры") {
                    VStack(alignment: .leading) {
                        HStack {
                            Text("Частота")
                            Spacer()
                            Text("\(Int(band.freq_hz.rounded())) Hz")
                                .font(.system(.body, design: .monospaced))
                        }
                        Slider(
                            value: Binding(
                                get: { log10(max(20.0, min(20_000.0, band.freq_hz))) },
                                set: { band.freq_hz = pow(10.0, $0).rounded() }
                            ),
                            in: log10(20.0)...log10(20_000.0)
                        )
                        .tint(EQTheme.accent)
                    }

                    if band.kind.usesGain {
                        VStack(alignment: .leading) {
                            HStack {
                                Text("Усиление (Gain)")
                                Spacer()
                                Text(String(format: "%+.1f dB", band.gain_db))
                                    .font(.system(.body, design: .monospaced))
                            }
                            Slider(value: $band.gain_db, in: -18...18, step: 0.1)
                                .tint(EQTheme.accent)
                        }
                    }

                    VStack(alignment: .leading) {
                        HStack {
                            Text("Добротность (Q)")
                            Spacer()
                            Text(String(format: "%.2f", band.q))
                                .font(.system(.body, design: .monospaced))
                        }
                        Slider(value: $band.q, in: 0.2...10.0, step: 0.05)
                            .tint(EQTheme.accent)
                    }
                }

                Section {
                    Button(role: .destructive) {
                        onDelete()
                    } label: {
                        Text("Удалить полосу")
                    }
                }
            }
            .navigationTitle("Полоса EQ")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Отмена", action: onCancel)
                }
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button("Готово") {
                        onSave(band)
                    }
                    .fontWeight(.semibold)
                    .foregroundColor(EQTheme.accent)
                }
            }
        }
        .preferredColorScheme(.dark)
    }
}

// MARK: - Pass-Through Floating Overlay Window & Pill Button

private final class PassThroughOverlayWindow: UIWindow {
    weak var interactiveView: UIView?

    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        if rootViewController?.presentedViewController != nil {
            return super.hitTest(point, with: event)
        }
        guard let target = interactiveView, !target.isHidden, target.alpha > 0.01 else {
            return nil
        }
        let converted = target.convert(point, from: self)
        if target.bounds.insetBy(dx: -8, dy: -8).contains(converted) {
            return target.hitTest(converted, with: event) ?? target
        }
        return nil
    }
}

private final class SpotiEQRootViewController: UIViewController {
    override var preferredStatusBarStyle: UIStatusBarStyle { .lightContent }
}

@MainActor
final class SpotiEQOverlayManager: NSObject {
    static let shared = SpotiEQOverlayManager()

    private var overlayWindow: PassThroughOverlayWindow?
    private var pillButton: UIButton?
    private var dotView: UIView?
    private var isInstalled = false
    private let posXKey = "SpotiEQ.PillRightSide"
    private let posYKey = "SpotiEQ.PillYRatio"

    func installIfNeeded() {
        if isInstalled, overlayWindow?.windowScene != nil {
            overlayWindow?.isHidden = false
            return
        }

        guard let scene = activeWindowScene() else {
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(sceneDidActivate),
                name: UIScene.didActivateNotification,
                object: nil
            )
            return
        }

        let window = PassThroughOverlayWindow(windowScene: scene)
        window.windowLevel = .statusBar + 50
        window.backgroundColor = .clear

        let rootVC = SpotiEQRootViewController()
        rootVC.view.backgroundColor = .clear
        window.rootViewController = rootVC

        let pill = buildPillButton()
        rootVC.view.addSubview(pill)
        positionPill(pill, in: window.bounds)

        let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
        pill.addGestureRecognizer(pan)

        window.interactiveView = pill
        window.isHidden = false

        self.overlayWindow = window
        self.pillButton = pill
        self.isInstalled = true

        let store = SpotiEQStore.shared
        updatePillAppearance(
            enabled: store.config.enabled,
            swap: store.config.swap_channels,
            activeAudio: store.isStreamingAudio
        )
    }

    @objc private func sceneDidActivate() {
        installIfNeeded()
    }

    private func activeWindowScene() -> UIWindowScene? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        if let fg = scenes.first(where: { $0.activationState == .foregroundActive }) {
            return fg
        }
        return scenes.first
    }

    private func buildPillButton() -> UIButton {
        let btn = UIButton(type: .system)
        btn.frame = CGRect(x: 0, y: 0, width: 64, height: 32)
        btn.backgroundColor = UIColor(red: 0.08, green: 0.08, blue: 0.09, alpha: 0.90)
        btn.layer.cornerRadius = 16
        btn.layer.borderWidth = 1.0
        btn.layer.borderColor = UIColor(red: 0.11, green: 0.73, blue: 0.33, alpha: 0.85).cgColor
        btn.layer.shadowColor = UIColor.black.cgColor
        btn.layer.shadowOpacity = 0.45
        btn.layer.shadowOffset = CGSize(width: 0, height: 3)
        btn.layer.shadowRadius = 6

        btn.setTitle("  EQ", for: .normal)
        btn.setTitleColor(.white, for: .normal)
        btn.titleLabel?.font = UIFont.monospacedSystemFont(ofSize: 12, weight: .bold)
        btn.addTarget(self, action: #selector(openSheet), for: .touchUpInside)

        let dot = UIView(frame: CGRect(x: 11, y: 12, width: 8, height: 8))
        dot.layer.cornerRadius = 4
        dot.backgroundColor = UIColor(red: 0.11, green: 0.73, blue: 0.33, alpha: 1.0)
        dot.isUserInteractionEnabled = false
        btn.addSubview(dot)
        self.dotView = dot

        return btn
    }

    func updatePillAppearance(enabled: Bool, swap: Bool, activeAudio: Bool) {
        guard let btn = pillButton else { return }
        let title = swap ? "  EQ↔" : "  EQ"
        btn.setTitle(title, for: .normal)
        let targetWidth: CGFloat = swap ? 74 : 62
        if abs(btn.bounds.width - targetWidth) > 1 {
            let center = btn.center
            btn.bounds.size.width = targetWidth
            btn.center = center
            if let bounds = overlayWindow?.bounds {
                snapPillToEdge(btn, in: bounds, animated: false)
            }
        }
        if swap {
            btn.layer.borderColor = UIColor(red: 0.96, green: 0.65, blue: 0.14, alpha: 0.95).cgColor
        } else if enabled {
            btn.layer.borderColor = UIColor(red: 0.11, green: 0.73, blue: 0.33, alpha: 0.9).cgColor
        } else {
            btn.layer.borderColor = UIColor(white: 0.45, alpha: 0.7).cgColor
        }

        if activeAudio {
            dotView?.backgroundColor = UIColor(red: 0.11, green: 0.73, blue: 0.33, alpha: 1.0)
        } else if enabled {
            dotView?.backgroundColor = UIColor(red: 0.96, green: 0.65, blue: 0.14, alpha: 0.9)
        } else {
            dotView?.backgroundColor = UIColor(white: 0.5, alpha: 0.8)
        }
    }

    private func positionPill(_ pill: UIButton, in bounds: CGRect) {
        let defaults = UserDefaults.standard
        let rightSide = defaults.object(forKey: posXKey) as? Bool ?? true
        let yRatio = defaults.object(forKey: posYKey) as? Double ?? 0.34
        let safeTop: CGFloat = 90
        let safeBottom: CGFloat = max(safeTop + 100, bounds.height - 150)
        let y = safeTop + CGFloat(max(0.0, min(1.0, yRatio))) * (safeBottom - safeTop)
        let margin: CGFloat = 10
        let x = rightSide ? (bounds.width - pill.bounds.width / 2 - margin) : (pill.bounds.width / 2 + margin)
        pill.center = CGPoint(x: x, y: y)
    }

    private func snapPillToEdge(_ pill: UIButton, in bounds: CGRect, animated: Bool) {
        let margin: CGFloat = 10
        let safeTop: CGFloat = 80
        let safeBottom: CGFloat = max(safeTop + 80, bounds.height - 130)
        let clampedY = max(safeTop, min(safeBottom, pill.center.y))
        let rightSide = pill.center.x >= bounds.midX
        let targetX = rightSide ? (bounds.width - pill.bounds.width / 2 - margin) : (pill.bounds.width / 2 + margin)

        UserDefaults.standard.set(rightSide, forKey: posXKey)
        let yRatio = Double((clampedY - safeTop) / max(1, safeBottom - safeTop))
        UserDefaults.standard.set(yRatio, forKey: posYKey)

        let apply = {
            pill.center = CGPoint(x: targetX, y: clampedY)
        }
        if animated {
            UIView.animate(
                withDuration: 0.25,
                delay: 0,
                usingSpringWithDamping: 0.78,
                initialSpringVelocity: 0.4,
                options: [.curveEaseOut],
                animations: apply
            )
        } else {
            apply()
        }
    }

    @objc private func handlePan(_ gesture: UIPanGestureRecognizer) {
        guard let pill = pillButton, let view = overlayWindow?.rootViewController?.view else { return }
        let translation = gesture.translation(in: view)
        pill.center = CGPoint(x: pill.center.x + translation.x, y: pill.center.y + translation.y)
        gesture.setTranslation(.zero, in: view)

        if gesture.state == .ended || gesture.state == .cancelled {
            snapPillToEdge(pill, in: view.bounds, animated: true)
        }
    }

    @objc private func openSheet() {
        guard let rootVC = overlayWindow?.rootViewController,
              rootVC.presentedViewController == nil else {
            return
        }
        let sheetView = SpotiEQSheetView { [weak rootVC] in
            rootVC?.dismiss(animated: true)
        }
        let hosting = UIHostingController(rootView: sheetView)
        hosting.modalPresentationStyle = .pageSheet
        if let sheet = hosting.sheetPresentationController {
            sheet.detents = [.large(), .medium()]
            sheet.prefersGrabberVisible = true
        }
        rootVC.present(hosting, animated: true)
    }
}

// MARK: - C Entrypoint Called From SpotiEQHook.m

@_cdecl("spotieq_install_ui")
public func spotieq_install_ui() {
    DispatchQueue.main.async {
        SpotiEQOverlayManager.shared.installIfNeeded()
    }
}
