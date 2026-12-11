#!/usr/bin/env bash
# Roda um comando do Forge e falha se ele avisar que compilou ou ligou algo com o LLVM:
# um crate que voltou ao LLVM, também num build anterior guardado no cache, ou a std
# pré-compilada no lugar da compilada pelo Forge (FORGE_BUILD_STD).
#
# Uso: scripts/sem-llvm.sh forge build --release
set -euo pipefail

log=$(mktemp)
trap 'rm -f "$log"' EXIT
"$@" 2>&1 | tee "$log"
if grep -E "forge: warning: .*LLVM|FORGE_BUILD_STD: .*linking the toolchain's std" "$log" > /dev/null; then
    echo "::error::O Forge usou o LLVM:" >&2
    grep -E "forge: warning: .*LLVM|FORGE_BUILD_STD: .*linking the toolchain's std" "$log" >&2
    exit 1
fi
