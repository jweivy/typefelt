#!/bin/zsh
# Builds and signs "target.nosync/app.noindex/Typefelt.app", a place that neither iCloud nor Spotlight
# looks at. `./build.sh install` puts it into /Applications instead, as the only copy, and opens it.
set -euo pipefail
cd "$(dirname "$0")"

CARGO=$(command -v cargo || echo "$HOME/.cargo/bin/cargo")
export MACOSX_DEPLOYMENT_TARGET=14.0
"$CARGO" build --release --bin typefelt

# Put together and signed elsewhere: iCloud puts attributes on apps in ~/Documents, which can make signing fail.
OUT="target.nosync/app.noindex/Typefelt.app"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
APP="$WORK/Typefelt.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target.nosync/release/typefelt "$APP/Contents/MacOS/typefelt"
cp -R packs "$APP/Contents/Resources/Packs"
cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
cp THIRD-PARTY.md "$APP/Contents/Resources/THIRD-PARTY.md"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Typefelt</string>
    <key>CFBundleDisplayName</key><string>Typefelt</string>
    <key>CFBundleIdentifier</key><string>com.julianwei.keythock</string>
    <key>CFBundleExecutable</key><string>typefelt</string>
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
rm -rf "$OUT"
mkdir -p "$(dirname "$OUT")"
ditto "$APP" "$OUT"
echo "Built $OUT ($(du -sh "$APP" | cut -f1 | tr -d ' '))"

if [ "${1:-}" = "install" ]; then
    # One copy only: replace the installed app and remove the built one.
    osascript -e 'tell application id "com.julianwei.keythock" to quit' >/dev/null 2>&1 || true
    sleep 2
    rm -rf "/Applications/Typefelt.app"
    # Its names before 1 January 2027.
    rm -rf "/Applications/Soft Keys.app" "/Applications/Key Thock.app"
    ditto --noextattr --norsrc "$OUT" "/Applications/Typefelt.app"
    codesign --verify --strict "/Applications/Typefelt.app"
    rm -rf "$OUT"
    open "/Applications/Typefelt.app"
    echo "Installed /Applications/Typefelt.app"
fi
