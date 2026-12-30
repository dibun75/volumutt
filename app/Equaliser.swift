import SwiftUI

/// Ten bands from 31 Hz to 16 kHz, in dB from -12 to 12.
struct Bands: Codable, Equatable {
    var on = false
    var db = [Float](repeating: 0, count: 10)

    var json: [String: Any] { ["on": on, "db": db] }

    static let names = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"]
    static let presets: [(name: String, db: [Float])] = [
        ("Flat", [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        ("More bass", [6, 5, 4, 2, 0, 0, 0, 0, 0, 0]),
        ("Less bass", [-8, -6, -4, -2, 0, 0, 0, 0, 0, 0]),
        ("More treble", [0, 0, 0, 0, 0, 0, 2, 3, 5, 6]),
        ("Less treble", [0, 0, 0, 0, 0, 0, -2, -4, -6, -8]),
        ("Clear voices", [-6, -5, -3, -1, 1, 3, 4, 3, 0, -2]),
        ("Quiet evening", [-6, -4, -2, 0, 0, 1, 1, 0, -2, -4]),
    ]
}

struct BandsView: View {
    let bands: Bands
    let change: (Bands) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Toggle("Equaliser", isOn: Binding(get: { bands.on }, set: { change(Bands(on: $0, db: bands.db)) }))
                    .toggleStyle(.checkbox)
                Menu(Bands.presets.first { $0.db == bands.db }?.name ?? "Own setting") {
                    ForEach(Bands.presets, id: \.name) { p in
                        Button(p.name) { change(Bands(on: true, db: p.db)) }
                    }
                }
                .fixedSize()
                .accessibilityLabel("Equaliser presets")
            }
            .controlSize(.small)
            HStack(spacing: 4) {
                ForEach(0..<10, id: \.self) { i in
                    VStack(spacing: 2) {
                        BandSlider(db: bands.db[i], label: "\(Bands.names[i]) hertz") {
                            var b = bands
                            b.db[i] = $0
                            b.on = true
                            change(b)
                        }
                        Text(Bands.names[i]).font(.system(size: 9)).foregroundStyle(.secondary)
                    }
                }
            }
            .opacity(bands.on ? 1 : 0.5)
            Text("Lifting a band turns the rest down, so the app never gets louder than you set it.")
                .font(.caption2).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, 4)
    }
}

/// An upright slider. SwiftUI has none on the Mac.
private struct BandSlider: View {
    let db: Float
    let label: String
    let set: (Float) -> Void
    private let height: CGFloat = 70

    var body: some View {
        ZStack {
            Capsule().fill(.quaternary).frame(width: 3)
            Rectangle().fill(.secondary).frame(width: 9, height: 1)
            Circle().fill(db == 0 ? Color.secondary : Color.accentColor).frame(width: 11, height: 11)
                .offset(y: -CGFloat(db) / 12 * (height - 11) / 2)
        }
        .frame(width: 22, height: height)
        .contentShape(Rectangle())
        .gesture(DragGesture(minimumDistance: 0).onChanged { g in
            let up = (height / 2 - g.location.y) / ((height - 11) / 2)
            // Half steps. Easy to find the middle again.
            set(Float(min(max(up, -1), 1) * 24).rounded() / 2)
        })
        .help("\(label): \(db.formatted()) dB")
        .accessibilityElement()
        .accessibilityLabel(label)
        .accessibilityValue("\(db.formatted()) decibels")
        .accessibilityAdjustableAction { d in
            switch d {
            case .increment: set(min(db + 1, 12))
            case .decrement: set(max(db - 1, -12))
            @unknown default: break
            }
        }
    }
}
