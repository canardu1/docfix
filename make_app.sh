#!/bin/bash
# Builds DocFix.app in the project folder.
set -e
cd "$(dirname "$0")"

# Usa il cargo-home locale se esiste (creato durante lo sviluppo).
if [ -d ".cargo-home" ]; then
    export CARGO_HOME="$(pwd)/.cargo-home"
fi

cargo build --release

APP="DocFix.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp target/release/docfix "$APP/Contents/MacOS/"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>DocFix</string>
    <key>CFBundleDisplayName</key>
    <string>DocFix</string>
    <key>CFBundleIdentifier</key>
    <string>com.github.canardu1.docfix</string>
    <key>CFBundleVersion</key>
    <string>1.0</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0</string>
    <key>CFBundleExecutable</key>
    <string>docfix</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>
            <string>Immagine</string>
            <key>CFBundleTypeRole</key>
            <string>Viewer</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>public.image</string>
            </array>
        </dict>
    </array>
</dict>
</plist>
PLIST

echo "Creato: $APP"
echo "Per aprirla: open \"$APP\"  (oppure doppio clic nel Finder)"
