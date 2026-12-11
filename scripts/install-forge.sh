#!/usr/bin/env bash
# Instala o Forge (https://github.com/0xtlt/forge), o backend que compila o projeto sem LLVM,
# a partir de um commit fixo, com o plugin para o toolchain de rust-toolchain.toml.
#
# Commit fixo do fork até https://github.com/0xtlt/forge/pull/1131 sair numa release do Forge.
# Sem ele, o app compilado pelo Forge entra em pânico ao iniciar em x86-64 (cmpxchg16b oculto
# no CPUID) e a std não compila pelo Forge no Linux. Depois, use a release oficial.
#
# Uso: scripts/install-forge.sh   (Linux, macOS e Git Bash no Windows)
# Instala em $FORGE_HOME (padrão ~/.forge) e pula a compilação se o commit já estiver lá.
set -euo pipefail

FORGE_REPO=${FORGE_REPO:-https://github.com/Thiagolino8/forge.git}
FORGE_REF=${FORGE_REF:-88552457f5411c6584aceda3cb3175cdb21f7425}
FORGE_HOME=${FORGE_HOME:-$HOME/.forge}
export FORGE_HOME

root=$(cd "$(dirname "$0")/.." && pwd)
toolchain=$(sed -n 's/^channel = "\(.*\)"/\1/p' "$root/rust-toolchain.toml")
stamp="$FORGE_HOME/jbb-forge-ref"

case "$(uname -s)" in
    Darwin) plugin=librustc_codegen_forge.dylib exe=forge ;;
    Linux) plugin=librustc_codegen_forge.so exe=forge ;;
    MINGW* | MSYS* | CYGWIN*) plugin=rustc_codegen_forge.dll exe=forge.exe ;;
    *) echo "Sistema sem suporte do Forge: $(uname -s)" >&2; exit 1 ;;
esac

# O stamp guarda também o checksum do forge instalado: um `forge self-update` troca o binário
# pela release oficial e força a reinstalação deste commit.
wanted() { echo "$FORGE_REPO $FORGE_REF $toolchain $(cksum < "$FORGE_HOME/bin/$exe")"; }
if [[ -f "$stamp" && -x "$FORGE_HOME/bin/$exe" && "$(cat "$stamp")" == "$(wanted)" ]]; then
    echo "Forge $FORGE_REF já instalado em $FORGE_HOME para $toolchain"
    exit 0
fi

# rustc-dev e llvm-tools só servem para compilar o plugin; rust-src é da std compilada pelo Forge.
rustup toolchain install "$toolchain" --profile minimal --component rustc-dev,rust-src,llvm-tools

src=${FORGE_SRC:-${XDG_CACHE_HOME:-$HOME/.cache}/jbb-forge-src}
if [[ ! -d "$src/.git" ]]; then
    git init -q "$src"
    git -C "$src" remote add origin "$FORGE_REPO"
fi
git -C "$src" remote set-url origin "$FORGE_REPO"
git -C "$src" fetch -q --depth 1 origin "$FORGE_REF"
git -C "$src" checkout -q --detach FETCH_HEAD

# RUSTC_BOOTSTRAP: o plugin usa APIs internas do rustc, também num toolchain estável.
(cd "$src" && RUSTC_BOOTSTRAP=1 cargo "+$toolchain" build --release --locked \
    -p rustc_codegen_forge -p forge-tool --target-dir target-jbb)

"$src/target-jbb/release/$exe" setup --backend "$src/target-jbb/release/$plugin"
wanted > "$stamp"
