#!/usr/bin/env bash
# Genera el .deb y el AppImage de FrameRush (GUI, CLI y helper), sin firmar.
#
# Compila en release la CLI y el helper, los copia como sidecars de Tauri
# (`binaries/<nombre>-<triple>`, que el bundle deja en `usr/bin` junto a la GUI) y ejecuta
# `cargo tauri build` con `tauri.bundle.linux.json` encima de la configuración normal. La
# carpeta de compilación sale de `cargo metadata`, así que respeta CARGO_TARGET_DIR.
#
# Tauri pide compilar en el sistema base más antiguo que se quiera soportar (glibc), con
# WebKitGTK 4.1: Ubuntu 22.04 o Debian 12 (v2.tauri.app/distribute/debian/).
#
# Uso: bash scripts/package-linux.sh   (necesita tauri-cli: cargo install tauri-cli --version "^2.0.0" --locked)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tauri="$root/apps/gui/src-tauri"

cd "$root"
triple="$(rustc --print host-tuple)"
target="$(cargo metadata --format-version 1 --no-deps |
    grep -o '"target_directory":"[^"]*"' | head -n 1 | cut -d '"' -f 4)"
if [ -z "$target" ]; then
    echo "no se pudo leer target_directory de cargo metadata" >&2
    exit 1
fi

cargo build --release --locked -p framerush-cli -p framerush-helper

mkdir -p "$tauri/binaries"
for name in framerush framerush-helper; do
    install -m 0755 "$target/release/$name" "$tauri/binaries/$name-$triple"
done

cd "$tauri"
cargo tauri build --config "$tauri/tauri.bundle.linux.json"

for f in "$target"/release/bundle/deb/*.deb "$target"/release/bundle/appimage/*.AppImage; do
    if [ -e "$f" ]; then echo "Paquete: $f"; fi
done
