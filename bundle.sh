#!/bin/sh
set -eu

ROOT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
APP_BUNDLE="$ROOT_DIR/target/release/MacMirror.app"
CONTENTS_DIR="$APP_BUNDLE/Contents"

cd "$ROOT_DIR"
cargo build --release

rm -rf "$APP_BUNDLE"
mkdir -p "$CONTENTS_DIR/MacOS"
cp "$ROOT_DIR/target/release/MacMirror" "$CONTENTS_DIR/MacOS/MacMirror"
cp "$ROOT_DIR/Info.plist" "$CONTENTS_DIR/Info.plist"

codesign --force --deep --sign - "$APP_BUNDLE"
du -sh "$APP_BUNDLE"
