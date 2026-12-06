#!/usr/bin/env bash
# tools/vendor.sh : recreates vendor/{blitz,stylo,taffy} from pinned upstream sources plus
# patches/. To change a fork: commit in vendor/<name>, then refresh its patches with
#   rm -rf patches/<name> && git -C vendor/<name> format-patch -o ../../patches/<name> <base>
# where <base> is BLITZ_REV for blitz and the root commit for the crates.io forks.
set -euo pipefail
cd "$(dirname "$0")/.."
BLITZ_REV=56fe76f189d1c5b092d82d96f59b77728e5adcce

if [ ! -d vendor/blitz ]; then
  git init -q vendor/blitz
  git -C vendor/blitz remote add origin https://github.com/DioxusLabs/blitz.git
  git -C vendor/blitz fetch -q --depth 1 origin "$BLITZ_REV"
  git -C vendor/blitz checkout -q -b studio FETCH_HEAD
  git -C vendor/blitz am -q ../../patches/blitz/*.patch
fi

crate() {
  local name=$1 version=$2 dir=vendor/$1
  [ -d "$dir" ] && return
  mkdir -p "$dir"
  curl -fsSL "https://static.crates.io/crates/$name/$name-$version.crate" | tar -xz -C "$dir" --strip-components 1
  git -C "$dir" init -q
  echo target/ >> "$dir/.git/info/exclude"
  git -C "$dir" config core.autocrlf false
  git -C "$dir" add -A
  git -C "$dir" -c user.name=vendor -c user.email=vendor@localhost commit -qm "$name $version from crates.io"
  git -C "$dir" am -q "../../patches/$name"/*.patch
}
crate stylo 0.25.0
crate taffy 0.16.1
echo "vendor ready"
