#!/bin/sh
# Install dvn for the current user on Linux or macOS.
#
#   curl -LsSf https://github.com/mgao6767/dvn/releases/latest/download/install.sh | sh
#
# DVN_INSTALL_DIR  where the program goes, ~/.local/bin by default
# DVN_VERSION      a release such as v0.1.0, the latest by default
set -eu

fail() {
    echo "dvn was not installed: $*" >&2
    exit 1
}

# In a function, so that a download that breaks off runs nothing.
main() {
    case "$(uname -s) $(uname -m)" in
        "Linux x86_64") target=x86_64-unknown-linux-gnu ;;
        "Linux aarch64" | "Linux arm64") target=aarch64-unknown-linux-gnu ;;
        "Darwin x86_64") target=x86_64-apple-darwin ;;
        "Darwin arm64") target=aarch64-apple-darwin ;;
        *) fail "there is no package for $(uname -s) $(uname -m). Build it with cargo, see https://github.com/mgao6767/dvn#install" ;;
    esac
    dir=${DVN_INSTALL_DIR:-$HOME/.local/bin}
    releases=https://github.com/mgao6767/dvn/releases
    if [ -n "${DVN_VERSION:-}" ]; then
        from=$releases/download/$DVN_VERSION
    else
        from=$releases/latest/download
    fi
    file=dvn-$target.tar.gz

    temp=$(mktemp -d)
    trap 'rm -rf "$temp"' EXIT
    curl -LsSf -o "$temp/$file" "$from/$file" || fail "could not download $from/$file"
    curl -LsSf -o "$temp/$file.sha256" "$from/$file.sha256" || fail "could not download the checksum"
    (
        cd "$temp"
        if command -v sha256sum >/dev/null; then
            sha256sum -c "$file.sha256" >/dev/null
        else
            shasum -a 256 -c "$file.sha256" >/dev/null
        fi
    ) || fail "the download does not match its checksum"
    tar -xzf "$temp/$file" -C "$temp"
    version=$("$temp"/dvn-*/dvn --version) || fail "the program does not run on this system. Build it with cargo, see https://github.com/mgao6767/dvn#install"

    # Renamed into place, so that a running dvn is not disturbed.
    mkdir -p "$dir"
    cp "$temp"/dvn-*/dvn "$dir/.dvn-new"
    chmod 755 "$dir/.dvn-new"
    mv -f "$dir/.dvn-new" "$dir/dvn"
    echo "Installed $version in $dir"
    case ":$PATH:" in
        *":$dir:"*) ;;
        *) echo "To run it by name, add this line to the profile of your shell: export PATH=\"$dir:\$PATH\"" ;;
    esac
}

main
