#!/usr/bin/env bash
# Vendors the files this crate takes from a mavai-R release: the JSON
# Schema of the configuration format and the configuration file of the
# judged conformance cases. Their home is mavai-R; the copies under
# vendor/mavai-R are never edited here.
#
#   scripts/vendor-mavai-r.sh <tag>      fetch the release and replace the copies
#   scripts/vendor-mavai-r.sh --check    fetch the tag named in SOURCE and fail
#                                        if the copies differ from it
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
dest="$root/vendor/mavai-R"
base="https://github.com/mavai-org/mavai-R/releases/download"

fetch() {  # fetch <tag> <directory>: the vendored layout, built from the release
  local tag="$1" out="$2" tmp
  tmp="$(mktemp -d)"
  curl --fail --silent --show-error --location -o "$tmp/interchange.zip" "$base/$tag/interchange-$tag.zip"
  curl --fail --silent --show-error --location -o "$tmp/formats.zip" "$base/$tag/formats-$tag.zip"
  mkdir -p "$tmp/interchange" "$tmp/formats" "$out/mock"
  unzip -q "$tmp/interchange.zip" -d "$tmp/interchange"
  unzip -q "$tmp/formats.zip" -d "$tmp/formats"
  cp "$tmp/interchange/mavai-mock-lm-1.schema.json" "$out/"
  cp "$tmp/formats/mock/judged.yaml" "$tmp/formats/mock/README.md" "$out/mock/"
  printf '%s\n' "$tag" > "$out/SOURCE"
  rm -rf "$tmp"
}

case "${1:-}" in
  --check)
    tag="$(cat "$dest/SOURCE")"
    fresh="$(mktemp -d)"
    fetch "$tag" "$fresh"
    if diff -r "$fresh" "$dest"; then
      echo "vendor/mavai-R matches mavai-R $tag"
    else
      echo "error: vendor/mavai-R differs from mavai-R $tag; run scripts/vendor-mavai-r.sh $tag" >&2
      exit 1
    fi
    ;;
  v*)
    rm -rf "$dest"
    mkdir -p "$dest"
    fetch "$1" "$dest"
    echo "vendored mavai-R $1 into vendor/mavai-R"
    ;;
  *)
    echo "usage: scripts/vendor-mavai-r.sh <tag> | --check" >&2
    exit 2
    ;;
esac
