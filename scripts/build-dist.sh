#!/usr/bin/env bash
# Compila cada plugin de plugins/ a wasm32-wasip2 y deja en dist/<editor>__<nombre>/ lo que
# instala el marketplace del core: plugin.toml, el .wasm y locales/ (si los trae).
# Ejecútalo y haz commit de dist/ al publicar una versión nueva de un plugin.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

for dir in plugins/*/; do
    manifest="$dir/plugin.toml"
    [ -f "$manifest" ] || continue
    package="$(sed -n 's/^name = "\(.*\)"/\1/p' "$dir/Cargo.toml" | head -n1)"
    id="$(sed -n 's/^id = "\(.*\)"/\1/p' "$manifest" | head -n1)"
    wasm="$(sed -n 's/^wasm = "\(.*\)"/\1/p' "$manifest" | head -n1)"
    folder="${id//\//__}"
    echo "== $id ($package)"
    cargo build --release --target wasm32-wasip2 -p "$package"
    rm -rf "dist/$folder"
    mkdir -p "dist/$folder"
    cp "$manifest" "dist/$folder/plugin.toml"
    cp "target/wasm32-wasip2/release/${package//-/_}.wasm" "dist/$folder/$wasm"
    if [ -d "$dir/locales" ]; then
        cp -r "$dir/locales" "dist/$folder/locales"
    fi
    (cd "dist/$folder" && sha256sum "$wasm")
done
