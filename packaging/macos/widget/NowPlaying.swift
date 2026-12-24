import SwiftUI
import WidgetKit

/// The mini player as Spotifast last drew it (src/mac_gallery.rs). Sizes and
/// places are in the skin's own pixels.
struct Snapshot: Decodable {
    struct Area: Decodable {
        let x, y, width, height: CGFloat
    }
    struct Button: Decodable {
        let action: String
        let area: Area
    }
    /// No text means the running clock.
    struct Label: Decodable {
        let text: String?
        let area: Area
        let size: CGFloat
        let bold: Bool
        let align: Int
        let color: [Double]
    }
    struct Bar: Decodable {
        let area: Area
        let color: [Double]
    }

    let title, artist: String
    let playing: Bool
    let span: [Double]?
    let width, height: CGFloat
    let picture: Data
    let top, bottom: [Double]?
    let buttons: [Button]
    let labels: [Label]
    let bar: Bar?

    /// When the song started and ends, while it plays.
    var time: ClosedRange<Date>? {
        guard let span, span.count == 2, span[0] < span[1] else { return nil }
        return Date(timeIntervalSince1970: span[0])...Date(timeIntervalSince1970: span[1])
    }

    static func current() -> Snapshot? {
        // The extension's own home is its sandbox. The entitlement grants
        // read access to this one file relative to the user's actual home.
        guard let home = getpwuid(getuid())?.pointee.pw_dir else { return nil }
        let file = URL(fileURLWithPath: String(cString: home))
            .appendingPathComponent("Library/Caches/me.paolino.spotifast/widget/now-playing.json")
        guard let data = try? Data(contentsOf: file) else { return nil }
        return try? JSONDecoder().decode(Snapshot.self, from: data)
    }
}

private extension Color {
    init(_ rgb: [Double]) {
        self.init(red: rgb[0] / 255, green: rgb[1] / 255, blue: rgb[2] / 255)
    }
}

private struct Entry: TimelineEntry {
    let date = Date()
    let player: Snapshot?
}

private struct Provider: TimelineProvider {
    func placeholder(in context: Context) -> Entry {
        Entry(player: nil)
    }

    func getSnapshot(in context: Context, completion: @escaping (Entry) -> Void) {
        completion(Entry(player: Snapshot.current()))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        // The player requests a refresh on track and playback changes.
        // Periodically catch up if the system deferred a reload.
        let entry = Entry(player: Snapshot.current())
        completion(Timeline(entries: [entry], policy: .after(entry.date.addingTimeInterval(900))))
    }
}

struct Player: View {
    let player: Snapshot

    var body: some View {
        GeometryReader { space in
            let scale = min(space.size.width / player.width, space.size.height / player.height)
            ZStack(alignment: .topLeading) {
                if let image = NSImage(data: player.picture) {
                    fullColor(Image(nsImage: image).resizable().interpolation(.high))
                        .accessibilityLabel(player.title.isEmpty ? "Spotifast" : "\(player.title), \(player.artist)")
                }
                if let bar = player.bar, let time = player.time {
                    // SwiftUI moves this by itself, between refreshes.
                    ProgressView(timerInterval: time, countsDown: false) {} currentValueLabel: {}
                        .progressViewStyle(.linear)
                        .tint(Color(bar.color))
                        // It has one height, a little more than most skins' line.
                        .scaleEffect(y: min(1, bar.area.height * scale / 8))
                        .placed(bar.area, scale)
                }
                ForEach(player.labels.indices, id: \.self) { index in
                    label(player.labels[index], scale)
                }
                ForEach(player.buttons.indices, id: \.self) { index in
                    button(player.buttons[index], scale)
                }
            }
            .frame(width: player.width * scale, height: player.height * scale)
            .position(x: space.size.width / 2, y: space.size.height / 2)
        }
        .privacySensitive()
    }

    /// A tinted desktop would flatten the picture to its outline.
    @ViewBuilder
    private func fullColor(_ image: Image) -> some View {
        if #available(macOS 15, *) {
            image.widgetAccentedRenderingMode(.fullColor)
        } else {
            image
        }
    }

    @ViewBuilder
    private func label(_ label: Snapshot.Label, _ scale: CGFloat) -> some View {
        let edge: Alignment = label.align < 0 ? .topLeading : label.align > 0 ? .topTrailing : .top
        Group {
            if let text = label.text {
                Text(text)
            } else if let time = player.time {
                Text(timerInterval: time, countsDown: false).monospacedDigit()
            }
        }
        .font(.system(size: label.size * scale, weight: label.bold ? .bold : .regular))
        .foregroundStyle(Color(label.color))
        .multilineTextAlignment(label.align < 0 ? .leading : label.align > 0 ? .trailing : .center)
        .lineLimit(1)
        .placed(label.area, scale, edge)
    }

    private func button(_ button: Snapshot.Button, _ scale: CGFloat) -> some View {
        let name: LocalizedStringKey =
            switch button.action {
            case "previous": "Previous"
            case "next": "Next"
            default: player.playing ? "Pause" : "Play"
            }
        return Link(destination: URL(string: "spotifast-widget://\(button.action)")!) {
            Color.clear.contentShape(Rectangle())
        }
        .accessibilityLabel(name)
        .placed(button.area, scale)
    }
}

private extension View {
    func placed(_ area: Snapshot.Area, _ scale: CGFloat, _ alignment: Alignment = .center) -> some View {
        frame(width: area.width * scale, height: area.height * scale, alignment: alignment)
            .offset(x: area.x * scale, y: area.y * scale)
    }
}

/// The card's own colours carried on above and below it: a widget is taller
/// than the mini player.
struct Surround: View {
    let player: Snapshot?

    var body: some View {
        if let top = player?.top, let bottom = player?.bottom {
            VStack(spacing: 0) {
                Color(top)
                Color(bottom)
            }
        } else {
            Rectangle().fill(.background)
        }
    }
}

struct SpotifastWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "rocks.spotifast.Spotifast.NowPlaying", provider: Provider()) { entry in
            Group {
                if let player = entry.player {
                    Player(player: player)
                } else {
                    Text("Open Spotifast to play music").font(.headline)
                }
            }
            .widgetURL(URL(string: "spotifast-widget://show"))
            .containerBackground(for: .widget) { Surround(player: entry.player) }
        }
        .configurationDisplayName("Now Playing")
        .description("The mini player, in the skin you chose in Spotifast.")
        .supportedFamilies([.systemMedium])
        .contentMarginsDisabled()
        // The skin's own colours are the point of it.
        .containerBackgroundRemovable(false)
    }
}

#if !PREVIEW
@main
struct SpotifastWidgets: WidgetBundle {
    var body: some Widget {
        SpotifastWidget()
    }
}
#endif
