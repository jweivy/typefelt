#!/bin/zsh
# Builds and signs "target/Key Thock.app". Installs nothing.
set -euo pipefail
cd "$(dirname "$0")"

CARGO=$(command -v cargo || echo "$HOME/.cargo/bin/cargo")
export MACOSX_DEPLOYMENT_TARGET=14.0
"$CARGO" build --release --bin key-thock

# In target/, because iCloud syncs ~/Documents and puts attributes on apps there, which can make signing
# fail. It leaves cargo's target folder alone, but no other folder that was tried.
APP="target/Key Thock.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/key-thock "$APP/Contents/MacOS/key-thock"
cp -R packs "$APP/Contents/Resources/Packs"
cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
cp THIRD-PARTY.md "$APP/Contents/Resources/THIRD-PARTY.md"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Key Thock</string>
    <key>CFBundleDisplayName</key><string>Key Thock</string>
    <key>CFBundleIdentifier</key><string>com.julianwei.keythock</string>
    <key>CFBundleExecutable</key><string>key-thock</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>LSUIElement</key><true/>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# The same signing identity every time keeps the Input Monitoring permission across rebuilds. The
# hardened runtime also stops other programs from loading code into an app that can hear the keyboard.
IDENTITY=$(security find-identity -v -p codesigning | awk -F'"' '/Apple Development/ {print $2; exit}')
codesign --force --options runtime --sign "${IDENTITY:--}" "$APP"
codesign --verify --strict "$APP"
echo "Built $APP ($(du -sh "$APP" | cut -f1 | tr -d ' '))"
