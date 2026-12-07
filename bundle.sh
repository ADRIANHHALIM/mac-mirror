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

SIZE_KB=$(du -sk "$APP_BUNDLE" | awk '{print $1}')
if [ "$SIZE_KB" -gt 7168 ]; then
    echo "MacMirror.app exceeds the 7 MiB size budget (${SIZE_KB} KiB)" >&2
    exit 1
fi

NON_SYSTEM_LIBS=$(otool -L "$APP_BUNDLE/Contents/MacOS/MacMirror" | tail -n +2 | awk '{print $1}' | grep -Ev '^(/System/Library/|/usr/lib/)' || true)
if [ -n "$NON_SYSTEM_LIBS" ]; then
    echo "MacMirror links non-system libraries:" >&2
    echo "$NON_SYSTEM_LIBS" >&2
    exit 1
fi
