#!/usr/bin/env bash
# Compila a biblioteca nativa do Companion (Rust/UniFFI) para o Android e gera o binding Kotlin.
#
#   .so    -> companion-android/app/src/main/jniLibs/<abi>/libatelier_companion_ffi.so  (fora do git)
#   Kotlin -> companion-android/app/build/generated/source/uniffi/main/kotlin            (fora do git)
#
# Uso: companion-android/scripts/build-nativo.sh   (de qualquer pasta)
# Variáveis: ANDROID_NDK_HOME (padrão: NDK 29 do SDK local), ABIS (padrão: "arm64-v8a x86_64").
# Requisitos: cargo-ndk, targets aarch64-linux-android e x86_64-linux-android no rustup.
# Alinhamento ELF de 16 KiB (Android 15+): companion-ffi/build.rs passa -Wl,-z,max-page-size=16384
# ao linkar para Android; o script confere com readelf e falha se algum LOAD não for 0x4000.
set -euo pipefail

RAIZ="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$RAIZ"

export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-/home/spcwizz/android-sdk/ndk/29.0.14206865}"
ABIS="${ABIS:-arm64-v8a x86_64}"
JNILIBS="companion-android/app/src/main/jniLibs"
SAIDA_KOTLIN="companion-android/app/build/generated/source/uniffi/main/kotlin"
LIB="libatelier_companion_ffi.so"

[ -d "$ANDROID_NDK_HOME" ] || { echo "NDK não encontrado em $ANDROID_NDK_HOME" >&2; exit 1; }

alvos=()
for abi in $ABIS; do alvos+=(-t "$abi"); done

echo "==> .so Android (release): $ABIS"
cargo ndk "${alvos[@]}" --platform 30 -o "$JNILIBS" build -p atelier-companion-ffi --release

echo "==> conferindo alinhamento ELF de 16 KiB"
for abi in $ABIS; do
    so="$JNILIBS/$abi/$LIB"
    [ -f "$so" ] || { echo "faltou $so" >&2; exit 1; }
    alinhamentos="$(readelf -lW "$so" | awk '$1 == "LOAD" { print $NF }' | sort -u)"
    if [ "$alinhamentos" != "0x4000" ]; then
        echo "$so: segmentos LOAD com alinhamento '$alinhamentos' (esperado 0x4000)" >&2
        exit 1
    fi
    echo "    $abi: LOAD Align 0x4000 ok"
done

echo "==> binding Kotlin (UniFFI, a partir da lib do host)"
cargo build -p atelier-companion-ffi
rm -rf "$SAIDA_KOTLIN"
cargo run -q -p atelier-companion-ffi --features bindgen --bin uniffi-bindgen -- \
    generate --library "target/debug/$LIB" --config companion-ffi/uniffi.toml --language kotlin --out-dir "$SAIDA_KOTLIN"
echo "    $(find "$SAIDA_KOTLIN" -name '*.kt')"
