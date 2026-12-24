import SwiftUI
import WidgetKit

struct Track: Decodable {
    let title: String
    let artist: String
    let playing: Bool

    static func current() -> Track? {
        // The extension's own home is its sandbox. The entitlement grants
        // read access to this one file relative to the user's actual home.
        guard let home = getpwuid(getuid())?.pointee.pw_dir else { return nil }
        let file = URL(fileURLWithPath: String(cString: home))
            .appendingPathComponent("Library/Caches/me.paolino.spotifast/widget/now-playing.json")
        guard let data = try? Data(contentsOf: file) else { return nil }
        return try? JSONDecoder().decode(Track.self, from: data)
    }
}

private struct Entry: TimelineEntry {
    let date = Date()
    let track: Track?
}

private struct Provider: TimelineProvider {
    func placeholder(in context: Context) -> Entry {
        // Match the sample music in src/demo.rs. Never show listening history in the gallery.
        Entry(track: Track(title: "Rosewood", artist: "Bonobo", playing: true))
    }

    func getSnapshot(in context: Context, completion: @escaping (Entry) -> Void) {
        completion(context.isPreview ? placeholder(in: context) : Entry(track: Track.current()))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        // The player requests a refresh on track and playback changes.
        // Periodically catch up if the system deferred a reload.
        let entry = Entry(track: Track.current())
        completion(Timeline(entries: [entry], policy: .after(entry.date.addingTimeInterval(900))))
    }
}

private struct Player: View {
    let track: Track?

    var body: some View {
        VStack(spacing: 12) {
            HStack(spacing: 12) {
                Image(systemName: "waveform")
                    .font(.title2.bold())
                    .foregroundStyle(.primary)
                    .frame(width: 44, height: 44)
                    .background(.mint.opacity(0.22), in: RoundedRectangle(cornerRadius: 12))
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    if let track {
                        Text(track.title).font(.headline)
                        Text(track.artist).font(.subheadline).foregroundStyle(.secondary)
                    } else {
                        Text("Spotifast").font(.headline)
                        Text("Open Spotifast to play music").font(.subheadline).foregroundStyle(.secondary)
                    }
                }
                .lineLimit(1)
                .privacySensitive()
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let track {
                HStack(spacing: 16) {
                    control("previous", "backward.fill", "Previous")
                    if track.playing {
                        control("play-pause", "pause.fill", "Pause")
                    } else {
                        control("play-pause", "play.fill", "Play")
                    }
                    control("next", "forward.fill", "Next")
                }
            }
        }
        .widgetURL(URL(string: "spotifast-widget://show"))
        .containerBackground(.background, for: .widget)
    }

    private func control(_ action: String, _ symbol: String, _ label: LocalizedStringKey) -> some View {
        Link(destination: URL(string: "spotifast-widget://\(action)")!) {
            Image(systemName: symbol)
                .font(.title2)
                .frame(width: 56, height: 44)
                .background(action == "play-pause" ? Color.mint.opacity(0.25) : Color.primary.opacity(0.08), in: Capsule())
        }
        .accessibilityLabel(label)
    }
}

@main
struct SpotifastWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "rocks.spotifast.Spotifast.NowPlaying", provider: Provider()) {
            Player(track: $0.track)
        }
        .configurationDisplayName("Now Playing")
        .description("See the current track and control playback in Spotifast.")
        .supportedFamilies([.systemMedium])
    }
}
