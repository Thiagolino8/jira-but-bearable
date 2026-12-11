#!/usr/bin/env bash
# Falha se algum executável do Windows não foi ligado pelo link.exe do MSVC.
# O link.exe grava o cabeçalho Rich antes do cabeçalho PE; o lld-link (LLVM), não.
# Uso: scripts/conferir-linker.sh <arquivo.exe>...
set -euo pipefail
for exe in "$@"; do
    if [[ ! -f "$exe" ]]; then
        echo "::error::$exe não existe" >&2
        exit 1
    fi
    if ! head -c 1024 "$exe" | grep -aq Rich; then
        echo "::error::$exe não foi ligado pelo link.exe do MSVC (sem cabeçalho Rich)" >&2
        exit 1
    fi
done
