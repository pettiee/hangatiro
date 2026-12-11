#!/bin/sh
# Lefordítja a Hangátírót, és elkészíti belőle a Hangátíró.app alkalmazást (csak Macen).
set -e
cd "$(dirname "$0")"

echo "Fordítás... (az első alkalommal több percig is tarthat)"
cargo build --release

APP="Hangátíró.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/hangatiro "$APP/Contents/MacOS/hangatiro"

# ikon: a 1024 px-es PNG-ből .icns
if command -v iconutil >/dev/null 2>&1; then
  ICONSET="$(mktemp -d)/ikon.iconset"
  mkdir -p "$ICONSET"
  for s in 16 32 128 256 512; do
    sips -z $s $s assets/ikon.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
    d=$((s * 2))
    sips -z $d $d assets/ikon.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/ikon.icns"
fi

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Hangátíró</string>
    <key>CFBundleDisplayName</key>
    <string>Hangátíró</string>
    <key>CFBundleExecutable</key>
    <string>hangatiro</string>
    <key>CFBundleIdentifier</key>
    <string>hu.pettiee.hangatiro</string>
    <key>CFBundleIconFile</key>
    <string>ikon</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleVersion</key>
    <string>1.0</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.productivity</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSMicrophoneUsageDescription</key>
    <string>A Hangátíró a diktáláshoz hallgatja a mikrofont; a hang a beállításod szerint a gépen vagy a Groqnál íródik át.</string>
</dict>
</plist>
PLIST

# helyi (ad-hoc) aláírás, hogy a macOS elindítsa
codesign --force --deep -s - "$APP" 2>/dev/null || true

echo ""
echo "Kész: $(pwd)/$APP"
