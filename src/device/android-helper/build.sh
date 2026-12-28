#!/bin/sh
# Rebuild graphene-hierarchy.jar (the on-device hierarchy server) after changing HierarchyServer.java.
# Needs a JDK (javac) and the Android SDK (a platform's android.jar and build-tools' d8).
#
#   sh build.sh          rebuild the jar in place
#   sh build.sh --check  rebuild into a temporary folder and say whether it matches the committed jar byte for byte,
#                        so anyone can see that the jar graphene ships is built from HierarchyServer.java
#
# The committed jar was built with javac 17, build-tools 37.0.0 and the android-36 platform; the build is
# reproducible with those (other versions may write different bytes that do the same).
set -eu
cd "$(dirname "$0")"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
android_jar="$(ls -d "$sdk"/platforms/android-*/android.jar | sort -V | tail -1)"
d8="$(ls -d "$sdk"/build-tools/*/d8 | sort -V | tail -1)"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
javac -source 8 -target 8 -nowarn -Xlint:-options -bootclasspath "$android_jar" -d "$out" HierarchyServer.java
if [ "${1:-}" = "--check" ]; then
  "$d8" --release --min-api 21 --lib "$android_jar" --output "$out/graphene-hierarchy.jar" "$out"/dev/graphene/*.class
  echo "toolchain: $(javac -version 2>&1), $(basename "$(dirname "$d8")") d8, $(basename "$(dirname "$android_jar")")"
  echo "committed: $(shasum -a 256 graphene-hierarchy.jar | cut -d' ' -f1)"
  echo "rebuilt:   $(shasum -a 256 "$out/graphene-hierarchy.jar" | cut -d' ' -f1)"
  if cmp -s graphene-hierarchy.jar "$out/graphene-hierarchy.jar"; then
    echo "same: the committed jar is built from HierarchyServer.java"
  else
    echo "different: rebuild with the toolchain above, or look at what changed" >&2
    exit 1
  fi
  exit 0
fi
"$d8" --release --min-api 21 --lib "$android_jar" --output graphene-hierarchy.jar "$out"/dev/graphene/*.class
echo "built $(pwd)/graphene-hierarchy.jar ($(shasum -a 256 graphene-hierarchy.jar | cut -d' ' -f1))"
