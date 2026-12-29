#!/bin/sh
# Fails unless every file that states the version of ltxp states the same one, and the tag given
# as an argument, if any. Usage: sh test/versions.sh [TAG]
cd "$(dirname "$0")/.." || exit 1
want=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
status=0
check() {
    [ "$2" = "$want" ] && return
    echo "FAIL version: $1 has '$2', Cargo.toml has '$want'"
    status=1
}
for crate in ltxp ltxp_core ltxpfork; do
    check "Cargo.lock ($crate)" "$(grep -A1 "^name = \"$crate\"\$" Cargo.lock | sed -n 's/^version = "\(.*\)"/\1/p')"
done
check editors/emacs/ltxp.el "$(sed -n 's/^;; Version: *//p' editors/emacs/ltxp.el)"
check editors/vscode/package.json "$(sed -n 's/^  "version": "\(.*\)".*/\1/p' editors/vscode/package.json)"
[ $# = 0 ] || check "tag $1" "${1#v}"
exit $status
