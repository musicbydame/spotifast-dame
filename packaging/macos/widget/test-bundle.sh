#!/bin/bash
# Check the signed app a user gets, including universal builds.
set -euo pipefail
app="$1/Contents"
widget="$app/PlugIns/SpotifastWidget.appex"
plist="$widget/Contents/Info.plist"
test -x "$widget/Contents/MacOS/SpotifastWidget"
test "$(plutil -extract NSExtension.NSExtensionPointIdentifier raw "$plist")" = com.apple.widgetkit-extension
test "$(plutil -extract CFBundleIdentifier raw "$plist")" = "$(plutil -extract CFBundleIdentifier raw "$app/Info.plist").widget"
test "$(plutil -extract CFBundleVersion raw "$plist")" = "$(plutil -extract CFBundleVersion raw "$app/Info.plist")"
test "$(plutil -extract CFBundleURLTypes.1.CFBundleURLSchemes.0 raw "$app/Info.plist")" = spotifast-widget
for arch in $(lipo -archs "$app/MacOS/Spotifast"); do
    executable="$widget/Contents/MacOS/SpotifastWidget"
    lipo "$executable" -verify_arch "$arch"
    # Launching Swift's main directly traps during ExtensionKit startup.
    nm -arch "$arch" -gu "$executable" | grep -x '_NSExtensionMain'
    nm -arch "$arch" -gU "$executable" | grep ' T _main$'
done
codesign --verify --deep --strict "$1"
codesign -d --xml --entitlements - "$widget" 2>/dev/null | python3 -c '
import plistlib, sys
entitlements = plistlib.loads(sys.stdin.buffer.read())
assert entitlements["com.apple.security.app-sandbox"] is True
assert entitlements["com.apple.security.temporary-exception.files.home-relative-path.read-only"] == [
    "/Library/Caches/me.paolino.spotifast/widget/now-playing.json"
]'
