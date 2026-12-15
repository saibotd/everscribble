#!/usr/bin/env bash
# SPDX-License-Identifier: ISC
# Build and install Everscribble (binary, desktop entry, MIME type, metainfo,
# and app icon) into ~/.local and refresh desktop/icon caches.

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${HOME}/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}"
CACHE_DIR="${XDG_CACHE_HOME:-${HOME}/.cache}"

cd "$ROOT_DIR"

echo "Building Everscribble (release)..."
cargo build --release

install -Dm755 target/release/everscribble "${BIN_DIR}/everscribble"
install -Dm644 assets/io.github.saibotd.Everscribble.svg \
    "${DATA_DIR}/icons/hicolor/scalable/apps/io.github.saibotd.Everscribble.svg"
install -Dm644 assets/io.github.saibotd.Everscribble.desktop \
    "${DATA_DIR}/applications/io.github.saibotd.Everscribble.desktop"
install -Dm644 assets/io.github.saibotd.Everscribble.xml \
    "${DATA_DIR}/mime/packages/io.github.saibotd.Everscribble.xml"
install -Dm644 assets/io.github.saibotd.Everscribble.metainfo.xml \
    "${DATA_DIR}/metainfo/io.github.saibotd.Everscribble.metainfo.xml"

# Update any existing local/legacy icon copies so desktop caches stay in sync
for extra_icon in \
    "${DATA_DIR}/icons/hicolor/scalable/apps/org.everscribble.App.svg" \
    "${DATA_DIR}/everscribble/icons/hicolor/scalable/apps/io.github.saibotd.Everscribble.svg" \
    "${DATA_DIR}/everscribble/icons/io.github.saibotd.Everscribble.svg" \
    "${DATA_DIR}/everscribble/icons/hicolor/scalable/apps/org.everscribble.App.svg" \
    "${DATA_DIR}/everscribble/icons/org.everscribble.App.svg"
do
    if [[ -f "$extra_icon" ]]; then
        install -Dm644 assets/io.github.saibotd.Everscribble.svg "$extra_icon"
    fi
done

touch "${DATA_DIR}/icons/hicolor" "${DATA_DIR}/icons/hicolor/scalable/apps" 2>/dev/null || true

if command -v update-mime-database >/dev/null 2>&1; then
    update-mime-database "${DATA_DIR}/mime" || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "${DATA_DIR}/applications" || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "${DATA_DIR}/icons/hicolor" || true
elif command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -f -t "${DATA_DIR}/icons/hicolor" || true
fi

# Flush KDE Plasma icon & service caches so launcher/taskbar pick up updated SVGs
rm -f "${CACHE_DIR}/icon-cache.kcache"
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
    kbuildsycoca5 --noincremental >/dev/null 2>&1 || true
fi
if command -v dbus-send >/dev/null 2>&1; then
    for group in 0 1 2 3 4 5 6; do
        dbus-send --type=signal /KIconLoader org.kde.KIconLoader.iconChanged "int32:${group}" 2>/dev/null || true
    done
fi

echo "Installed Everscribble to ${BIN_DIR}/everscribble and refreshed desktop caches."
