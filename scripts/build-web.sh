#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

output="${1:-target/web}"
target_dir="${CARGO_TARGET_DIR:-target}"
wasm_bindgen="${WASM_BINDGEN:-wasm-bindgen}"

if ! command -v "$wasm_bindgen" >/dev/null 2>&1 || [ "$("$wasm_bindgen" --version)" != "wasm-bindgen 0.2.130" ]; then
    echo "Install the matching generator with cargo install wasm-bindgen-cli --version 0.2.130 --locked" >&2
    exit 1
fi

cargo build --locked --profile web --target wasm32-unknown-unknown -p psh-web
"$wasm_bindgen" --target web --no-typescript --remove-name-section --remove-producers-section --out-dir "$output" \
    "$target_dir/wasm32-unknown-unknown/web/psh_web.wasm"
mkdir -p "$output/pdfjs"
tar -xzf vendor/pdfjs-dist-5.4.624.tar.gz -C "$output/pdfjs"
