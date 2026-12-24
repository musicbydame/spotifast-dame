import WidgetKit

@_cdecl("spotifast_reload_widget")
public func reloadWidget() {
    WidgetCenter.shared.reloadTimelines(ofKind: "rocks.spotifast.Spotifast.NowPlaying")
}
