#!/bin/sh
# Builds the corner shop with the tools of Xcode or the Android SDK alone:
#   ./build.sh ios [folder]       → folder/Shop.app, for a simulator
#   ./build.sh android [folder]   → folder/Shop.apk
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=${2:-$here/build}
mkdir -p "$out"

case "${1:-}" in
ios)
  app=$out/Shop.app
  mkdir -p "$app"
  xcrun -sdk iphonesimulator swiftc -parse-as-library -O -target "$(uname -m)-apple-ios17.0-simulator" "$here/Shop.swift" -o "$app/Shop"
  cat > "$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>com.example.cornershop</string>
  <key>CFBundleName</key><string>Corner Shop</string>
  <key>CFBundleExecutable</key><string>Shop</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>MinimumOSVersion</key><string>17.0</string>
  <key>UILaunchScreen</key><dict/>
  <key>UIDeviceFamily</key><array><integer>1</integer></array>
</dict></plist>
PLIST
  codesign --force --sign - "$app" 2>/dev/null
  echo "$app"
  ;;
android)
  sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}
  [ -d "$sdk" ] || sdk=$HOME/Android/Sdk
  tools=$(ls -d "$sdk"/build-tools/*/ | sort -V | tail -1)
  jar=$(ls "$sdk"/platforms/android-*/android.jar | sort -V | tail -1)
  work=$out/android
  mkdir -p "$work/classes"
  "$tools/aapt2" link -o "$work/bare.apk" -I "$jar" --manifest "$here/AndroidManifest.xml"
  javac -nowarn -source 11 -target 11 -classpath "$jar" -d "$work/classes" "$here/Shop.java" 2>"$work/javac.log" || { cat "$work/javac.log" >&2; exit 1; }
  "$tools/d8" --min-api 26 --lib "$jar" --output "$work" "$work"/classes/com/example/cornershop/*.class
  (cd "$work" && zip -q bare.apk classes.dex)
  "$tools/zipalign" -f 4 "$work/bare.apk" "$work/aligned.apk"
  [ -f "$work/key.jks" ] || keytool -genkeypair -keystore "$work/key.jks" -storepass android -alias shop -keyalg RSA -validity 9999 -dname CN=shop 2>/dev/null
  "$tools/apksigner" sign --ks "$work/key.jks" --ks-pass pass:android --out "$out/Shop.apk" "$work/aligned.apk"
  echo "$out/Shop.apk"
  ;;
*)
  echo "usage: $0 ios|android [folder]" >&2
  exit 2
  ;;
esac
