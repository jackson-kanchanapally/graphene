#!/bin/sh
# Rebuild graphine-hierarchy.jar (the on-device hierarchy server) after changing HierarchyServer.java.
# Needs a JDK (javac) and the Android SDK (a platform's android.jar and build-tools' d8).
set -eu
cd "$(dirname "$0")"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
android_jar="$(ls -d "$sdk"/platforms/android-*/android.jar | sort -V | tail -1)"
d8="$(ls -d "$sdk"/build-tools/*/d8 | sort -V | tail -1)"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
javac -source 8 -target 8 -nowarn -Xlint:-options -bootclasspath "$android_jar" -d "$out" HierarchyServer.java
"$d8" --release --min-api 21 --lib "$android_jar" --output graphine-hierarchy.jar "$out"/dev/graphine/*.class
echo "built $(pwd)/graphine-hierarchy.jar"
