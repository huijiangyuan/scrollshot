#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="ScrollShot"
BUNDLE_ID="com.personal.scrollshot"
APP_DIR="$ROOT_DIR/dist/${APP_NAME}.app"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

cd "$ROOT_DIR"

echo "==> Building release binary..."
cargo build --release -p scrollshot-app

echo "==> Generating app icon..."
ICONSET_DIR="$TMP_DIR/AppIcon.iconset"
mkdir -p "$ICONSET_DIR"
python3 - "$TMP_DIR/icon_1024.png" <<'PY'
import math, struct, sys, zlib

out_path = sys.argv[1]
size = 1024
raw = bytearray()
cx = cy = size / 2.0
radius = size * 0.42
corner = size * 0.22

for y in range(size):
    raw.append(0)  # PNG filter type 0
    for x in range(size):
        # Rounded square mask (squircle-like)
        dx = max(abs(x - cx) - (radius - corner), 0.0)
        dy = max(abs(y - cy) - (radius - corner), 0.0)
        dist = math.hypot(dx, dy)
        if dist > corner + 1.5:
            raw.extend((0, 0, 0, 0))
            continue
        alpha = 255 if dist <= corner - 0.5 else int(max(0.0, min(1.0, (corner + 1.5 - dist) / 2.0)) * 255)

        # Clean vibrant rose-pink background matching header badge & Dock icon
        r, g, b = 236, 72, 153

        # White rounded frame + downward arrow glyph matching UI badge
        nx = (x - cx) / radius
        ny = (y - cy) / radius
        fx = max(abs(nx) - 0.44, 0.0)
        fy = max(abs(ny) - 0.44, 0.0)
        fdist = math.hypot(fx, fy)
        on_border = (0.04 <= fdist <= 0.16)
        on_shaft = (-0.06 <= nx <= 0.06 and -0.28 <= ny <= 0.20)
        t_wing = (ny - 0.04) / 0.24
        on_wing = (0.0 <= t_wing <= 1.0) and (
            abs(nx + 0.24 * (1.0 - t_wing)) <= 0.065 or abs(nx - 0.24 * (1.0 - t_wing)) <= 0.065
        )

        if on_border or on_shaft or on_wing:
            r, g, b = 255, 255, 255

        raw.extend((r, g, b, alpha))

def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff)

ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
idat = zlib.compress(bytes(raw), level=6)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")
with open(out_path, "wb") as f:
    f.write(png)
PY

for px in 16 32 128 256 512; do
    sips -z "$px" "$px" "$TMP_DIR/icon_1024.png" --out "$ICONSET_DIR/icon_${px}x${px}.png" >/dev/null
    px2=$((px * 2))
    sips -z "$px2" "$px2" "$TMP_DIR/icon_1024.png" --out "$ICONSET_DIR/icon_${px}x${px}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET_DIR" -o "$TMP_DIR/AppIcon.icns"

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$ROOT_DIR/target/release/scrollshot-app" "$APP_DIR/Contents/MacOS/scrollshot-app"
chmod +x "$APP_DIR/Contents/MacOS/scrollshot-app"
cp "$ROOT_DIR/resources/Info.plist" "$APP_DIR/Contents/Info.plist"
if [[ -n "${APP_VERSION:-}" ]]; then
    CLEAN_VERSION="${APP_VERSION#v}"
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $CLEAN_VERSION" "$APP_DIR/Contents/Info.plist" || true
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $CLEAN_VERSION" "$APP_DIR/Contents/Info.plist" || true
fi
cp "$TMP_DIR/AppIcon.icns" "$APP_DIR/Contents/Resources/AppIcon.icns"

# Prefer a stable local signing identity so macOS TCC permissions persist across rebuilds.
SIGN_ID="${SIGN_IDENTITY:-}"
if [[ -z "$SIGN_ID" ]]; then
    SIGN_ID="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/ScrollShot Local Dev/ {print $2; exit}' || true)"
fi
if [[ -z "$SIGN_ID" ]]; then
    SIGN_ID="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Apple Development/ {print $2; exit}' || true)"
fi
echo "==> Signing bundle (${SIGN_ID:-ad-hoc})..."
codesign --force --deep --sign "${SIGN_ID:--}" --identifier "$BUNDLE_ID" "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

echo "==> Done: $APP_DIR"
