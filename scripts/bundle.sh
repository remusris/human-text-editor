#!/bin/sh
# Build a release binary and wrap it in "dist/Human Text Editor.app".
#
# Run from a terminal, the editor borrows the terminal's privacy permissions.
# As an app bundle it has its own identity, so Input Monitoring, Microphone
# and Camera are granted to (and can be revoked from) the editor itself.
set -eu
cd "$(dirname "$0")/.."

cargo build --release -p human-text-editor

APP="dist/Human Text Editor.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp resources/Info.plist "$APP/Contents/Info.plist"
cp resources/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
cp target/release/human-text-editor "$APP/Contents/MacOS/human-text-editor"

# Ad-hoc signature: enough for macOS to track permissions for this build.
# A rebuild is a new identity to macOS and will be asked again.
codesign --force --sign - "$APP"

echo "Built $APP"
