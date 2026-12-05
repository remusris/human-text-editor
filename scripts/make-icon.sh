#!/bin/sh
# Regenerate the app icon from scripts/make-icon.swift (macOS only: it draws
# with AppKit and packs with iconutil). Writes:
#
#   resources/AppIcon.icns   the macOS app bundle's icon
#   resources/icon.png       512×512: the Linux desktop icon, and what the
#                            app sets as its Dock icon when run unbundled
#   ios/App/Resources/Assets.xcassets/AppIcon.appiconset/icon-1024.png
#                            the iOS app's icon
#
# All three are committed, so building the apps never needs this script.
set -eu
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

swift scripts/make-icon.swift "$work/icon-1024.png"

set_dir="$work/AppIcon.iconset"
mkdir "$set_dir"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$work/icon-1024.png" --out "$set_dir/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" "$work/icon-1024.png" --out "$set_dir/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil --convert icns --output resources/AppIcon.icns "$set_dir"
sips -z 512 512 "$work/icon-1024.png" --out resources/icon.png >/dev/null

ios_icon=ios/App/Resources/Assets.xcassets/AppIcon.appiconset/icon-1024.png
swift scripts/make-icon.swift "$ios_icon" --ios

echo "Wrote resources/AppIcon.icns, resources/icon.png and $ios_icon"
