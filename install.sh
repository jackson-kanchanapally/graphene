#!/bin/sh
# Installs graphene on macOS and Linux: downloads the release for this computer, checks it against its SHA-256 sum and
# puts the one file it consists of into a folder.
#
#   curl -fsSL https://raw.githubusercontent.com/jackson-kanchanapally/graphene/main/install.sh | sh
#
# GRAPHENE_VERSION      a version, such as v0.2.0 (default: the newest release)
# GRAPHENE_INSTALL_DIR  where to put it (default: ~/.local/bin)
set -eu

repo="https://github.com/jackson-kanchanapally/graphene"
dir="${GRAPHENE_INSTALL_DIR:-$HOME/.local/bin}"

fail() {
    echo "graphene: $1" >&2
    exit 1
}

main() {
    command -v curl >/dev/null 2>&1 || fail "curl is needed to download it"

    cpu=$(uname -m)
    case "$(uname -s)" in
        Darwin)
            # (A shell that runs under Rosetta says x86_64 on an Apple chip.)
            if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ]; then cpu=arm64; fi
            os=apple-darwin
            ;;
        Linux) os=unknown-linux-gnu ;;
        *) fail "this script is for macOS and Linux. On Windows use install.ps1, or: cargo install --git $repo" ;;
    esac
    case "$cpu" in
        x86_64 | amd64) cpu=x86_64 ;;
        arm64 | aarch64) cpu=aarch64 ;;
        *) fail "there is no build for $cpu. With Rust installed: cargo install --git $repo" ;;
    esac

    version="${GRAPHENE_VERSION:-}"
    if [ -z "$version" ]; then
        # (The address that /releases/latest leads to ends in the version.)
        latest=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$repo/releases/latest") || fail "cannot reach $repo/releases"
        version=${latest##*/}
        case "$version" in
            v*) ;;
            *) fail "there is no release yet. With Rust installed: cargo install --git $repo" ;;
        esac
    fi

    name="graphene-$version-$cpu-$os"
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    echo "Downloading graphene $version ($cpu-$os)"
    curl -fsSL -o "$tmp/$name.tar.gz" "$repo/releases/download/$version/$name.tar.gz" || fail "there is no $name.tar.gz in release $version"
    curl -fsSL -o "$tmp/sum" "$repo/releases/download/$version/$name.tar.gz.sha256" || fail "the checksum of $name.tar.gz is missing"

    want=$(cut -d ' ' -f 1 "$tmp/sum")
    if command -v sha256sum >/dev/null 2>&1; then
        got=$(sha256sum "$tmp/$name.tar.gz" | cut -d ' ' -f 1)
    else
        got=$(shasum -a 256 "$tmp/$name.tar.gz" | cut -d ' ' -f 1)
    fi
    [ -n "$want" ] && [ "$want" = "$got" ] || fail "the download does not match its checksum, so it was not installed"

    tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
    mkdir -p "$dir"
    # (Beside the old one and then in its place: a graphene that is running keeps its file.)
    cp "$tmp/$name/graphene" "$dir/.graphene.new"
    chmod 755 "$dir/.graphene.new"
    mv -f "$dir/.graphene.new" "$dir/graphene"
    echo "Installed $("$dir/graphene" --version) in $dir"

    case ":$PATH:" in
        *":$dir:"*) ;;
        *)
            echo
            echo "$dir is not in your PATH. Add this line to your shell's profile (~/.zshrc, ~/.bashrc) and open a new terminal:"
            echo "  export PATH=\"$dir:\$PATH\""
            ;;
    esac
    echo
    echo "Next, in your app's folder:"
    echo "  graphene init      # finds your app and writes .graphene/graphene.yaml"
    echo "  graphene doctor    # says what is missing, if anything"
    echo "  graphene smoke     # opens your app and checks it"
}

main
