#!/bin/sh
# Builds Devcmd.app (release) into apps/macos/build/.
#   scripts/bundle.sh            build the app
#   scripts/bundle.sh --install  also copy it to /Applications
#   DEVCMD_SIGN_IDENTITY="Developer ID Application: …"  sign for notarization
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' ../../Cargo.toml | head -1)
swift build -c release --arch arm64 --arch x86_64 2>/dev/null || swift build -c release
BINDIR=$(swift build -c release --arch arm64 --arch x86_64 --show-bin-path 2>/dev/null || swift build -c release --show-bin-path)
BIN=$BINDIR/Devcmd
[ -x "$BIN" ] || BIN=$(ls -d .build/apple/Products/Release/Devcmd 2>/dev/null || ls -d .build/release/Devcmd)
WIDGETS=$(dirname "$BIN")/DevcmdWidgets
APP=build/Devcmd.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/Devcmd"
cp Resources/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
# The widgets: an app extension the system finds inside the app.
APPEX="$APP/Contents/PlugIns/DevcmdWidgets.appex"
mkdir -p "$APPEX/Contents/MacOS"
cp "$WIDGETS" "$APPEX/Contents/MacOS/DevcmdWidgets"
cat > "$APPEX/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>devcmd Widgets</string>
  <key>CFBundleDisplayName</key><string>devcmd</string>
  <key>CFBundleIdentifier</key><string>dev.devcmd.app.widgets</string>
  <key>CFBundleExecutable</key><string>DevcmdWidgets</string>
  <key>CFBundlePackageType</key><string>XPC!</string>
  <key>CFBundleShortVersionString</key><string>${VERSION:-0.0.0}</string>
  <key>CFBundleVersion</key><string>${VERSION:-0.0.0}</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSExtension</key>
  <dict>
    <key>NSExtensionPointIdentifier</key><string>com.apple.widgetkit-extension</string>
  </dict>
</dict>
</plist>
PLIST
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
# Developer ID (release builds in CI, for notarization) or ad hoc (local builds).
# The extension first (sandboxed, may read ~/Library/Application Support/devcmd), then the app.
if [ -n "${DEVCMD_SIGN_IDENTITY:-}" ]; then
  codesign --force --options runtime --timestamp --entitlements Resources/Widgets.entitlements --sign "$DEVCMD_SIGN_IDENTITY" "$APPEX"
  codesign --force --options runtime --timestamp --sign "$DEVCMD_SIGN_IDENTITY" "$APP"
else
  codesign --force --entitlements Resources/Widgets.entitlements --sign - "$APPEX"
  codesign --force --sign - "$APP"
fi
echo "✓ $APP"
if [ "${1:-}" = "--install" ]; then
  rm -rf /Applications/Devcmd.app
  cp -R "$APP" /Applications/
  # Let the system pick up the widgets of the new version.
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f /Applications/Devcmd.app >/dev/null 2>&1 || true
  pluginkit -a /Applications/Devcmd.app/Contents/PlugIns/DevcmdWidgets.appex >/dev/null 2>&1 || true
  echo "✓ /Applications/Devcmd.app"
fi
