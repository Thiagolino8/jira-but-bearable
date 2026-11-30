#!/usr/bin/env bash

# O Bash só executa o bloco depois de receber o script inteiro pelo pipe.
(
    set -euo pipefail

    fail() {
        printf '%s\n' "$*" >&2
        exit 1
    }

    can_install_package() {
        if (( EUID == 0 )); then return 0; fi
        command -v sudo >/dev/null || return 1
        sudo -n -l -- "$@" >/dev/null 2>&1 || { [[ -t 2 ]] && sudo -l -- "$@" >/dev/null; }
    }

    install_macos_app() (
        applications="$HOME/Applications"
        bundle='Jira but bearable.app'
        destination="$applications/$bundle"
        staging="$applications/.jira-but-bearable-install"

        mkdir -p "$applications"
        mkdir -m 700 "$staging" || fail "Não foi possível reservar $staging para a instalação."
        trap '
            if [[ -e "$staging/anterior" || -L "$staging/anterior" ]] &&
                [[ ! -e "$destination" && ! -L "$destination" ]]; then
                mv "$staging/anterior" "$destination" || exit 1
            fi
            rm -rf -- "$staging"
        ' EXIT

        ditto -x -k "$1" "$staging/novo"
        new_app="$staging/novo/$bundle"
        [[ -x "$new_app/Contents/MacOS/jbb" && -x "$new_app/Contents/MacOS/jbb-mcp" ]] ||
            fail 'O pacote do macOS não contém jbb e jbb-mcp.'
        if [[ -e "$destination" || -L "$destination" ]]; then
            mv "$destination" "$staging/anterior"
        fi
        mv "$new_app" "$destination"
        printf 'Abra %s.\n' "$destination"
    )

    system=$(uname -s)
    arch=$(uname -m)
    admin=()
    formats=()
    package_manager=()

    case "$system" in
        Linux)
            [[ "$arch" == x86_64 ]] || fail "O release para Linux requer x86_64. Arquitetura detectada: $arch."
            libc=$(getconf GNU_LIBC_VERSION 2>/dev/null || true)
            if ! [[ "$libc" =~ ^glibc\ ([0-9]+)\.([0-9]+) ]] ||
                (( BASH_REMATCH[1] < 2 || (BASH_REMATCH[1] == 2 && BASH_REMATCH[2] < 35) )); then
                fail 'O release para Linux requer glibc 2.35 ou superior.'
            fi
            platform=linux_x86_64
            if command -v apt-get >/dev/null && command -v dpkg >/dev/null; then
                package_manager=(apt-get install -y)
                formats+=(.deb)
            elif command -v dnf >/dev/null; then
                package_manager=(dnf install -y)
                formats+=(.rpm)
            elif command -v zypper >/dev/null; then
                # A exceção vale só para o RPM local, verificado abaixo.
                package_manager=(zypper --non-interactive install --allow-unsigned-rpm)
                formats+=(.rpm)
            fi
            ;;
        Darwin)
            # O sysctl também detecta Apple Silicon quando o terminal roda sob Rosetta.
            [[ "$arch" == arm64 || "$(sysctl -n hw.optional.arm64 2>/dev/null)" == 1 ]] ||
                fail 'O release para macOS requer Apple Silicon.'
            platform=macos_arm64
            formats+=(.app.zip)
            ;;
        *) fail "Sistema sem instalador Bash: $system. No Windows, use install.ps1." ;;
    esac
    formats+=(.tar.gz)

    releases=https://github.com/Thiagolino8/jira-but-bearable/releases
    work_dir=$(mktemp -d "${TMPDIR:-/tmp}/jbb-install.XXXXXX")
    trap 'rm -rf -- "$work_dir"' EXIT
    curl -fsSL --proto '=https' --retry 2 -o "$work_dir/SHA256SUMS.txt" "$releases/latest/download/SHA256SUMS.txt"

    asset=''
    pattern="^jira-but-bearable_([0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.+-]+)?)_${platform}"
    for format in "${formats[@]}"; do
        while read -r hash name || [[ -n "$hash" ]]; do
            name=${name#\*}
            if [[ "$hash" =~ ^[[:xdigit:]]{64}$ && "$name" =~ $pattern && "$name" == "${BASH_REMATCH[0]}$format" ]]; then
                version=${BASH_REMATCH[1]}
                if [[ "$format" == .deb || "$format" == .rpm ]]; then
                    can_install_package "${package_manager[@]}" "$work_dir/$name" || continue 2
                    if (( EUID != 0 )); then admin=(sudo); fi
                fi
                asset=$name
                break 2
            fi
        done < "$work_dir/SHA256SUMS.txt"
    done
    [[ -n "$asset" ]] || fail "O release mais recente não tem pacote para $platform."

    printf 'Baixando %s.\n' "$asset"
    package="$work_dir/$asset"
    # Use a tag do manifesto para baixar o mesmo release mesmo se sair uma versão nova.
    curl -fsSL --proto '=https' --retry 2 -o "$package" "$releases/download/v$version/$asset"
    (
        cd "$work_dir"
        if command -v sha256sum >/dev/null; then
            printf '%s  %s\n' "$hash" "$asset" | sha256sum -c -
        else
            printf '%s  %s\n' "$hash" "$asset" | shasum -a 256 -c -
        fi
    ) || fail "Falha na verificação SHA-256 de $asset."

    case "$format" in
        .deb|.rpm)
            if [[ "$format" == .deb ]]; then chmod 755 "$work_dir"; fi
            "${admin[@]}" "${package_manager[@]}" "$package"
            ;;
        .app.zip) install_macos_app "$package" ;;
        .tar.gz)
            tar -xzf "$package" -C "$work_dir" jbb jbb-mcp
            destination="$HOME/.local/bin"
            mkdir -p "$destination"
            install -m 755 "$work_dir/jbb" "$work_dir/jbb-mcp" "$destination/"
            printf 'Binários instalados em %s.\n' "$destination"
            if [[ ":$PATH:" != *":$destination:"* ]]; then
                printf 'Adicione %s ao PATH para usar jbb e jbb-mcp pelo nome.\n' "$destination"
            fi
            ;;
    esac

    printf 'Jira but bearable %s instalado.\n' "$version"
)
