#!/usr/bin/env bash
# Stage a local Linux build for testing. No game data, credentials or runtime
# directories belong in this archive. Review LICENSE before distribution.
set -euo pipefail

if [[ $# != 1 || -z $1 ]]; then
    echo "Usage: $0 OUTPUT_DIRECTORY" >&2
    exit 2
fi
profile=${BOL_PACKAGE_PROFILE:-release}
case "$profile" in
    dev) tree=debug ;;
    release) tree=release ;;
    *) echo 'Select dev or release with BOL_PACKAGE_PROFILE.' >&2; exit 2 ;;
esac
mkdir -p -- "$1"
output=$(realpath -- "$1")
cd "$(dirname "$0")/.."
stage=$(mktemp -d "$output/.bol-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
revision=$(git rev-parse --short=12 HEAD)
name="bol-linux-$(uname -m)-$revision-$profile"
dest="$output/$name.tar.gz"
if [[ -e "$dest" || -L "$dest" ]]; then
    echo "Refusing to overwrite $dest" >&2
    exit 1
fi

export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
target=${CARGO_TARGET_DIR:-target}
cargo build --locked --profile "$profile" --target-dir "$target" -p bol-client -p bol-cli
mkdir "$stage/$name"
install -m 755 "$target/$tree/bol-client" "$target/$tree/bol-cli" "$stage/$name/"
install -m 644 LICENSE README.md "$stage/$name/"
(
    cd "$stage/$name"
    ./bol-cli version > VERSION
    ./bol-client --help >/dev/null
    sha256sum bol-client bol-cli LICENSE README.md VERSION > SHA256SUMS
    sha256sum --check SHA256SUMS
)
tar -C "$stage" -czf "$stage/package.tar.gz" "$name"
# Publish only the finished archive, without replacing an existing file.
ln -- "$stage/package.tar.gz" "$dest"
sha256sum "$dest"
