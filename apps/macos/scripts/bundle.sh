#!/bin/sh
# Builds Devcmd.app (release) into apps/macos/build/.
#   scripts/bundle.sh            build the app
#   scripts/bundle.sh --install  also copy it to /Applications
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' ../../Cargo.toml | head -1)
swift build -c release --arch arm64 --arch x86_64 2>/dev/null || swift build -c release
BIN=$(swift build -c release --show-bin-path 2>/dev/null)/Devcmd
[ -x "$BIN" ] || BIN=$(ls -d .build/apple/Products/Release/Devcmd 2>/dev/null || ls -d .build/release/Devcmd)
APP=build/Devcmd.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/Devcmd"
cp Resources/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>devcmd</string>
  <key>CFBundleDisplayName</key><string>devcmd</string>
  <key>CFBundleIdentifier</key><string>dev.devcmd.app</string>
  <key>CFBundleExecutable</key><string>Devcmd</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleShortVersionString</key><string>${VERSION:-0.0.0}</string>
  <key>CFBundleVersion</key><string>${VERSION:-0.0.0}</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$APP" >/dev/null 2>&1 || true
echo "✓ $APP"
if [ "${1:-}" = "--install" ]; then
  rm -rf /Applications/Devcmd.app
  cp -R "$APP" /Applications/
  echo "✓ /Applications/Devcmd.app"
fi
