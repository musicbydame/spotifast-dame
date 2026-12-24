#!/bin/bash
# Build Spotifast.app from a GUI binary, on a macOS machine.
#
#   packaging/macos/bundle.sh <binary> <output.app> <version>
#
# Set CODESIGN_IDENTITY to sign with a Developer ID; the default is an ad-hoc
# signature, which arm64 requires before the app will launch at all.
#
# The .icns is generated here from the committed 1024px PNG, because iconutil
# only exists on macOS. The Info.plist template lives next to this script.
set -euo pipefail

binary="$1"
app="$2"
version="$3"
here="$(cd "$(dirname "$0")" && pwd)"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

executable=Spotifast
identifier=rocks.spotifast.Spotifast
cp "$binary" "$app/Contents/MacOS/$executable"
chmod 755 "$app/Contents/MacOS/$executable"
# The build number has to be numbers: a release candidate's -rc1 comes off.
build="${version%%-*}"
sed -e "s/__VERSION__/$version/g" -e "s/__BUILD__/$build/g" \
    -e "s/__EXECUTABLE__/$executable/g" -e "s/__IDENTIFIER__/$identifier/g" "$here/Info.plist" \
    > "$app/Contents/Info.plist"
# Starting in the tray at login: a login item cannot pass --start-hidden, so
# SMAppService registers this agent from the bundle instead (#122).
mkdir -p "$app/Contents/Library/LaunchAgents"
cp "$here/autostart.plist" "$app/Contents/Library/LaunchAgents/$identifier.autostart.plist"

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
iconset="$scratch/spotifast.iconset"
mkdir -p "$iconset"
# iconutil reads only these base sizes, each with an optional @2x. It ignores
# an icon_64x64 without saying so, so generating one is two wasted sips calls.
for size in 16 32 128 256 512; do
    sips -z $size $size "$here/app-icon-1024.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z $double $double "$here/app-icon-1024.png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/spotifast.icns"

# The desktop gallery discovers only embedded WidgetKit extensions. Match
# the host architectures, including both halves of a universal release.
widget="$app/Contents/PlugIns/SpotifastWidget.appex"
mkdir -p "$widget/Contents/MacOS"
sed -e "s/__VERSION__/$version/g" -e "s/__BUILD__/$build/g" \
    -e "s/__IDENTIFIER__/$identifier/g" "$here/widget/Info.plist" > "$widget/Contents/Info.plist"
slices=()
for arch in $(lipo -archs "$binary"); do
    slice="$scratch/widget-$arch"
    # Start through Foundation so ExtensionKit has a running extension when
    # WidgetKit calls into it. Keep Swift's @main for that handoff.
    xcrun swiftc -target "$arch-apple-macosx14.0" -parse-as-library -application-extension \
        -Xlinker -e -Xlinker _NSExtensionMain -Xlinker -u -Xlinker _main \
        -O "$here/widget/NowPlaying.swift" -o "$slice"
    slices+=("$slice")
done
lipo -create "${slices[@]}" -output "$widget/Contents/MacOS/SpotifastWidget"

# Sign nested code first so the outer seal includes the signed widget.
sign=(--force --sign "${CODESIGN_IDENTITY:--}")
if [ -n "${CODESIGN_IDENTITY:-}" ]; then
    sign+=(--timestamp --options runtime)
fi
codesign "${sign[@]}" --entitlements "$here/widget/Widget.entitlements" "$widget"
codesign "${sign[@]}" "$app"
codesign --verify --deep --strict "$app"

echo "$app"
