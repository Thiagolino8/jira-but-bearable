# Executado pelo pkexec. O pacote vem da entrada padrão aberta pelo app.
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
umask 077
case "$1" in deb|rpm) ;; *) exit 1 ;; esac
stage=$(mktemp -d /var/tmp/jbb-update.XXXXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
package="$stage/update.$1"
cat > "$package"
digest=$(sha256sum -- "$package")
[ "${digest%% *}" = "$2" ] || exit 65
case "$1" in
    deb) apt-get install -y "$package" || exit 1 ;;
    rpm)
        if command -v dnf >/dev/null; then
            dnf install -y "$package" || exit 1
        else
            zypper --non-interactive install --allow-unsigned-rpm "$package" || exit 1
        fi ;;
esac
