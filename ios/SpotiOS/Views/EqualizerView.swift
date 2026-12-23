import SwiftUI
import UniformTypeIdentifiers

struct EqualizerView: View {
    @EnvironmentObject var core: SpotiCore

    @State private var showFileImporter = false
    @State private var showTextEditor = false
    @State private var showAddBand = false
    @State private var apoDraftText = ""
    @State private var apoPresetName = ""
    @State private var editingBandIndex: Int?

    private var dsp: DspConfig { core.state.dsp }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 16) {
                    // Live Frequency Response Curve
                    EqResponseGraph(core: core, dsp: dsp)
                        .frame(height: 175)
                        .padding(12)
                        .background(SpotiTheme.surface)
                        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))

                    // Master EQ & Channel Swap Card
                    VStack(spacing: 14) {
                        Toggle(isOn: Binding(
                            get: { dsp.enabled },
                            set: { val in
                                var next = dsp
                                next.enabled = val
                                core.updateDsp(next)
                            }
                        )) {
                            Label("Включить эквалайзер", systemImage: "waveform")
                                .font(.body.weight(.semibold))
                                .foregroundColor(.white)
                        }
                        .tint(SpotiTheme.accent)

                        Divider().background(Color.white.opacity(0.1))

                        Toggle(isOn: Binding(
                            get: { dsp.swapChannels },
                            set: { val in
                                var next = dsp
                                next.swapChannels = val
                                core.updateDsp(next)
                            }
                        )) {
                            VStack(alignment: .leading, spacing: 2) {
                                Label("Поменять каналы местами (L ↔ R)", systemImage: "arrow.left.arrow.right")
                                    .font(.body.weight(.semibold))
                                    .foregroundColor(.white)
                                Text("Работает в реальном времени даже если EQ выключен")
                                    .font(.caption2)
                                    .foregroundColor(SpotiTheme.textSecondary)
                            }
                        }
                        .tint(SpotiTheme.accent)

                        Divider().background(Color.white.opacity(0.1))

                        // Preamp Slider
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text("Preamp (предусиление)")
                                    .font(.subheadline.weight(.medium))
                                    .foregroundColor(.white)
                                Spacer()
                                Text(String(format: "%+.1f дБ", dsp.preampDb))
                                    .font(.subheadline.monospacedDigit().weight(.semibold))
                                    .foregroundColor(SpotiTheme.accent)
                            }
                            Slider(
                                value: Binding(
                                    get: { dsp.preampDb },
                                    set: { val in
                                        var next = dsp
                                        next.preampDb = (val * 2).rounded() / 2
                                        core.updateDsp(next)
                                    }
                                ),
                                in: -18.0...12.0
                            )
                            .tint(SpotiTheme.accent)
                        }

                        Toggle(isOn: Binding(
                            get: { dsp.limiterEnabled },
                            set: { val in
                                var next = dsp
                                next.limiterEnabled = val
                                core.updateDsp(next)
                            }
                        )) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Мягкий лимитер (анти-клиппинг)")
                                    .font(.subheadline)
                                    .foregroundColor(.white)
                                Text("Защищает от хрипов при усилении баса и частот")
                                    .font(.caption2)
                                    .foregroundColor(SpotiTheme.textSecondary)
                            }
                        }
                        .tint(SpotiTheme.accent)
                    }
                    .padding(16)
                    .background(SpotiTheme.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))

                    // Equalizer APO Text Import / Edit Actions
                    VStack(alignment: .leading, spacing: 12) {
                        Text("Пресет Equalizer APO (.txt)")
                            .font(.headline)
                            .foregroundColor(.white)

                        Text("Поддерживаются стандартные файлы Equalizer APO и AutoEQ: Preamp, Filter (PK/LS/HS/LP/HP/NO), Channel (L/R), Copy (L=R R=L), GraphicEQ.")
                            .font(.caption)
                            .foregroundColor(SpotiTheme.textSecondary)

                        HStack(spacing: 10) {
                            Button {
                                showFileImporter = true
                            } label: {
                                Label("Загрузить .txt", systemImage: "doc.badge.plus")
                                    .font(.subheadline.weight(.semibold))
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 12)
                                    .background(SpotiTheme.accent)
                                    .foregroundColor(.black)
                                    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                            }

                            Button {
                                Task {
                                    apoDraftText = await core.exportCurrentApoText()
                                    apoPresetName = dsp.activePresetName ?? "Мой пресет"
                                    showTextEditor = true
                                }
                            } label: {
                                Label("Вставить текст", systemImage: "doc.text")
                                    .font(.subheadline.weight(.semibold))
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 12)
                                    .background(SpotiTheme.card)
                                    .foregroundColor(.white)
                                    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                            }
                        }
                    }
                    .padding(16)
                    .background(SpotiTheme.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))

                    // Saved Presets
                    if !core.state.presets.isEmpty {
                        VStack(alignment: .leading, spacing: 10) {
                            Text("Сохранённые пресеты")
                                .font(.headline)
                                .foregroundColor(.white)

                            ForEach(core.state.presets) { preset in
                                HStack {
                                    Button {
                                        Task {
                                            _ = await core.applyApoText(name: preset.name, rawText: preset.rawApoText)
                                        }
                                    } label: {
                                        HStack {
                                            Image(systemName: dsp.activePresetName == preset.name ? "checkmark.circle.fill" : "circle")
                                                .foregroundColor(dsp.activePresetName == preset.name ? SpotiTheme.accent : SpotiTheme.textSecondary)
                                            Text(preset.name)
                                                .font(.subheadline.weight(.medium))
                                                .foregroundColor(.white)
                                            Spacer()
                                        }
                                    }

                                    if preset.id != "flat" {
                                        Button {
                                            core.deletePreset(id: preset.id)
                                        } label: {
                                            Image(systemName: "trash")
                                                .font(.caption)
                                                .foregroundColor(SpotiTheme.textSecondary)
                                                .padding(6)
                                        }
                                    }
                                }
                                .padding(.vertical, 4)
                            }
                        }
                        .padding(16)
                        .background(SpotiTheme.surface)
                        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                    }

                    // Parametric Bands List
                    VStack(alignment: .leading, spacing: 12) {
                        HStack {
                            Text("Полосы параметрика (\(dsp.bands.count))")
                                .font(.headline)
                                .foregroundColor(.white)
                            Spacer()
                            Button {
                                showAddBand = true
                            } label: {
                                Label("Добавить", systemImage: "plus.circle.fill")
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundColor(SpotiTheme.accent)
                            }
                        }

                        if dsp.bands.isEmpty {
                            Text("Нет активных полос (ровная АЧХ). Нажмите «Загрузить .txt» или «Добавить».")
                                .font(.caption)
                                .foregroundColor(SpotiTheme.textSecondary)
                                .padding(.vertical, 6)
                        } else {
                            ForEach(Array(dsp.bands.enumerated()), id: \.offset) { idx, band in
                                BandRowView(
                                    index: idx,
                                    band: band,
                                    onToggle: {
                                        var next = dsp
                                        next.bands[idx].enabled.toggle()
                                        core.updateDsp(next)
                                    },
                                    onEdit: {
                                        editingBandIndex = idx
                                    },
                                    onDelete: {
                                        var next = dsp
                                        next.bands.remove(at: idx)
                                        core.updateDsp(next)
                                    }
                                )
                            }
                        }
                    }
                    .padding(16)
                    .background(SpotiTheme.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))

                    Spacer(minLength: 90)
                }
                .padding(.horizontal, 16)
                .padding(.top, 8)
            }
            .background(SpotiTheme.background.ignoresSafeArea())
            .navigationTitle("Эквалайзер APO")
            .fileImporter(
                isPresented: $showFileImporter,
                allowedContentTypes: [.plainText, .text],
                allowsMultipleSelection: false
            ) { result in
                handleImportedFile(result)
            }
            .sheet(isPresented: $showTextEditor) {
                ApoTextEditorSheet(
                    presetName: $apoPresetName,
                    rawText: $apoDraftText,
                    onApply: { name, text, save in
                        Task {
                            _ = await core.applyApoText(name: name, rawText: text)
                            if save && !name.trimmingCharacters(in: .whitespaces).isEmpty {
                                core.savePreset(name: name, rawText: text)
                            }
                        }
                    }
                )
            }
            .sheet(isPresented: $showAddBand) {
                BandEditorSheet(
                    initialBand: EqBand(
                        enabled: true,
                        kind: .peaking,
                        freqHz: 1000,
                        gainDb: 0,
                        q: 1.41,
                        channel: .both
                    ),
                    title: "Новая полоса"
                ) { newBand in
                    var next = dsp
                    next.bands.append(newBand)
                    next.activePresetName = "Пользовательский"
                    core.updateDsp(next)
                }
            }
            .sheet(isPresented: Binding(
                get: { editingBandIndex != nil },
                set: { if !$0 { editingBandIndex = nil } }
            )) {
                if let idx = editingBandIndex, idx < dsp.bands.count {
                    BandEditorSheet(
                        initialBand: dsp.bands[idx],
                        title: "Полоса #\(idx + 1)"
                    ) { updated in
                        var next = dsp
                        next.bands[idx] = updated
                        next.activePresetName = "Пользовательский"
                        core.updateDsp(next)
                    }
                }
            }
        }
    }

    private func handleImportedFile(_ result: Result<[URL], Error>) {
        switch result {
        case .success(let urls):
            guard let url = urls.first else { return }
            let access = url.startAccessingSecurityScopedResource()
            defer { if access { url.stopAccessingSecurityScopedResource() } }
            do {
                let data = try Data(contentsOf: url)
                let text = decodePresetText(data)
                let name = url.deletingPathExtension().lastPathComponent
                Task {
                    _ = await core.applyApoText(name: name, rawText: text)
                    core.savePreset(name: name, rawText: text)
                }
            } catch {
                core.showToast("Не удалось прочитать файл: \(error.localizedDescription)")
            }
        case .failure(let err):
            core.showToast(err.localizedDescription)
        }
    }

    private func decodePresetText(_ data: Data) -> String {
        let encodings: [String.Encoding] = [
            .utf8,
            .utf16,
            .utf16LittleEndian,
            .utf16BigEndian,
            .windowsCP1251,
            .isoLatin1,
        ]
        for enc in encodings {
            if let str = String(data: data, encoding: enc) {
                return str.replacingOccurrences(of: "\u{FEFF}", with: "")
            }
        }
        return String(decoding: data, as: UTF8.self)
    }
}

struct EqResponseGraph: View {
    let core: SpotiCore
    let dsp: DspConfig

    private let minFreq = 20.0
    private let maxFreq = 20_000.0
    private let dbRange = 18.0
    private let samplePoints = 96

    private var curvePoints: [(Double, Double)] {
        let logMin = log10(minFreq)
        let logMax = log10(maxFreq)
        let freqs: [Double] = (0..<samplePoints).map { i in
            let t = Double(i) / Double(samplePoints - 1)
            return pow(10.0, logMin + t * (logMax - logMin))
        }
        let dbs = core.evaluateEqCurve(freqs: freqs)
        return zip(freqs, dbs).map { ($0, $1) }
    }

    var body: some View {
        VStack(spacing: 4) {
            GeometryReader { geo in
                let w = geo.size.width
                let h = geo.size.height
                let pts = curvePoints

                ZStack {
                    // Horizontal dB grid lines (-12, -6, 0, +6, +12)
                    ForEach([-12.0, -6.0, 0.0, 6.0, 12.0], id: \.self) { db in
                        let y = h * (0.5 - db / (2.0 * dbRange))
                        Path { p in
                            p.move(to: CGPoint(x: 0, y: y))
                            p.addLine(to: CGPoint(x: w, y: y))
                        }
                        .stroke(
                            db == 0 ? Color.white.opacity(0.30) : Color.white.opacity(0.08),
                            lineWidth: db == 0 ? 1.2 : 0.7
                        )
                    }

                    // Vertical frequency grid (50, 100, 500, 1k, 5k, 10k)
                    ForEach([50.0, 100.0, 500.0, 1000.0, 5000.0, 10_000.0], id: \.self) { hz in
                        let x = w * (log10(hz) - log10(minFreq)) / (log10(maxFreq) - log10(minFreq))
                        Path { p in
                            p.move(to: CGPoint(x: x, y: 0))
                            p.addLine(to: CGPoint(x: x, y: h))
                        }
                        .stroke(Color.white.opacity(0.08), lineWidth: 0.7)
                    }

                    // Filled area under curve
                    Path { p in
                        let zeroY = h * 0.5
                        for (i, pt) in pts.enumerated() {
                            let x = w * Double(i) / Double(pts.count - 1)
                            let clampedDb = min(dbRange, max(-dbRange, pt.1))
                            let y = h * (0.5 - clampedDb / (2.0 * dbRange))
                            if i == 0 {
                                p.move(to: CGPoint(x: x, y: zeroY))
                                p.addLine(to: CGPoint(x: x, y: y))
                            } else {
                                p.addLine(to: CGPoint(x: x, y: y))
                            }
                        }
                        p.addLine(to: CGPoint(x: w, y: zeroY))
                        p.closeSubpath()
                    }
                    .fill(
                        LinearGradient(
                            colors: [
                                (dsp.enabled ? SpotiTheme.accent : Color.gray).opacity(0.28),
                                (dsp.enabled ? SpotiTheme.accent : Color.gray).opacity(0.02),
                            ],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                    )

                    // Main curve stroke
                    Path { p in
                        for (i, pt) in pts.enumerated() {
                            let x = w * Double(i) / Double(pts.count - 1)
                            let clampedDb = min(dbRange, max(-dbRange, pt.1))
                            let y = h * (0.5 - clampedDb / (2.0 * dbRange))
                            if i == 0 {
                                p.move(to: CGPoint(x: x, y: y))
                            } else {
                                p.addLine(to: CGPoint(x: x, y: y))
                            }
                        }
                    }
                    .stroke(
                        dsp.enabled ? SpotiTheme.accent : Color.gray,
                        style: StrokeStyle(lineWidth: 2.2, lineCap: .round, lineJoin: .round)
                    )
                }
            }

            HStack {
                Text("20 Гц")
                Spacer()
                Text("100 Гц")
                Spacer()
                Text("1 кГц")
                Spacer()
                Text("5 кГц")
                Spacer()
                Text("20 кГц")
            }
            .font(.system(size: 10, design: .monospaced))
            .foregroundColor(SpotiTheme.textSecondary)
        }
    }
}

struct BandRowView: View {
    let index: Int
    let band: EqBand
    let onToggle: () -> Void
    let onEdit: () -> Void
    let onDelete: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Button(action: onToggle) {
                Image(systemName: band.enabled ? "checkmark.circle.fill" : "circle")
                    .foregroundColor(band.enabled ? SpotiTheme.accent : SpotiTheme.textSecondary)
            }

            Button(action: onEdit) {
                HStack(spacing: 8) {
                    Text(band.kind.shortLabel)
                        .font(.caption.bold().monospaced())
                        .padding(.horizontal, 6)
                        .padding(.vertical, 3)
                        .background(SpotiTheme.card)
                        .foregroundColor(.white)
                        .clipShape(RoundedRectangle(cornerRadius: 5))

                    Text(band.freqHz >= 1000
                         ? String(format: "%.2f кГц", band.freqHz / 1000.0)
                         : String(format: "%.0f Гц", band.freqHz))
                        .font(.subheadline.monospacedDigit())
                        .foregroundColor(.white)

                    Spacer()

                    Text(String(format: "%+.1f дБ", band.gainDb))
                        .font(.subheadline.monospacedDigit().weight(.semibold))
                        .foregroundColor(band.gainDb >= 0 ? SpotiTheme.accent : .orange)

                    Text(String(format: "Q %.2f", band.q))
                        .font(.caption.monospacedDigit())
                        .foregroundColor(SpotiTheme.textSecondary)

                    if band.channel != .both {
                        Text(band.channel.label)
                            .font(.caption2.bold())
                            .padding(.horizontal, 5)
                            .padding(.vertical, 2)
                            .background(Color.blue.opacity(0.25))
                            .foregroundColor(.cyan)
                            .clipShape(Capsule())
                    }
                }
            }

            Button(action: onDelete) {
                Image(systemName: "xmark.circle.fill")
                    .foregroundColor(SpotiTheme.textSecondary.opacity(0.7))
            }
        }
        .padding(.vertical, 4)
        .opacity(band.enabled ? 1.0 : 0.45)
    }
}

struct ApoTextEditorSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Binding var presetName: String
    @Binding var rawText: String
    @State private var saveToList = true
    let onApply: (String, String, Bool) -> Void

    var body: some View {
        NavigationStack {
            VStack(spacing: 12) {
                TextField("Название пресета", text: $presetName)
                    .padding(12)
                    .background(SpotiTheme.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .foregroundColor(.white)

                Toggle("Сохранить в список пресетов", isOn: $saveToList)
                    .tint(SpotiTheme.accent)
                    .font(.subheadline)

                TextEditor(text: $rawText)
                    .font(.system(.footnote, design: .monospaced))
                    .scrollContentBackground(.hidden)
                    .padding(10)
                    .background(SpotiTheme.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 12))
                    .foregroundColor(.white)

                Text("Пример:\nPreamp: -4.5 dB\nCopy: L=R R=L\nFilter 1: ON LSC Fc 105 Hz Gain 4.5 dB Q 0.71\nFilter 2: ON PK Fc 2500 Hz Gain -2.0 dB Q 1.41")
                    .font(.caption2.monospaced())
                    .foregroundColor(SpotiTheme.textSecondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(16)
            .background(SpotiTheme.background.ignoresSafeArea())
            .navigationTitle("Пресет Equalizer APO")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Отмена") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Применить") {
                        onApply(presetName, rawText, saveToList)
                        dismiss()
                    }
                    .fontWeight(.semibold)
                }
            }
        }
    }
}

struct BandEditorSheet: View {
    @Environment(\.dismiss) private var dismiss
    @State private var band: EqBand
    let title: String
    let onSave: (EqBand) -> Void

    init(initialBand: EqBand, title: String, onSave: @escaping (EqBand) -> Void) {
        _band = State(initialValue: initialBand)
        self.title = title
        self.onSave = onSave
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Тип и канал") {
                    Picker("Тип фильтра", selection: $band.kind) {
                        ForEach(FilterKind.allCases) { kind in
                            Text(kind.displayName).tag(kind)
                        }
                    }
                    Picker("Канал", selection: $band.channel) {
                        ForEach(ChannelTarget.allCases) { ch in
                            Text(ch.label).tag(ch)
                        }
                    }
                    .pickerStyle(.segmented)
                }

                Section("Параметры") {
                    VStack(alignment: .leading) {
                        HStack {
                            Text("Частота")
                            Spacer()
                            Text(String(format: "%.0f Гц", band.freqHz))
                                .monospacedDigit()
                                .foregroundColor(SpotiTheme.accent)
                        }
                        Slider(
                            value: Binding(
                                get: { log10(max(20.0, band.freqHz)) },
                                set: { band.freqHz = pow(10.0, $0).rounded() }
                            ),
                            in: log10(20.0)...log10(20_000.0)
                        )
                    }

                    VStack(alignment: .leading) {
                        HStack {
                            Text("Усиление (Gain)")
                            Spacer()
                            Text(String(format: "%+.1f дБ", band.gainDb))
                                .monospacedDigit()
                                .foregroundColor(SpotiTheme.accent)
                        }
                        Slider(value: $band.gainDb, in: -18.0...18.0, step: 0.1)
                    }

                    VStack(alignment: .leading) {
                        HStack {
                            Text("Добротность (Q)")
                            Spacer()
                            Text(String(format: "%.2f", band.q))
                                .monospacedDigit()
                                .foregroundColor(SpotiTheme.accent)
                        }
                        Slider(value: $band.q, in: 0.2...12.0, step: 0.05)
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(SpotiTheme.background)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Отмена") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Сохранить") {
                        onSave(band)
                        dismiss()
                    }
                    .fontWeight(.semibold)
                }
            }
        }
    }
}
