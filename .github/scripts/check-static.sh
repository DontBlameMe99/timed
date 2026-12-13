#!/bin/sh
# Fail unless the helper is an executable static binary. It ships to systems with no
# dynamic loader, so an interpreter or shared library means a broken release.
set -eu

DYNAMIC_LOADER=INTERP
SHARED_LIBRARY=NEEDED

helper="$1"

fail() {
  echo "$helper $1" >&2
  exit 1
}

[ -f "$helper" ] || fail "is missing"
[ -x "$helper" ] || fail "is not executable"
readelf -h "$helper" >/dev/null 2>&1 || fail "is not an ELF binary"

if readelf -l "$helper" | grep -q "$DYNAMIC_LOADER"; then
  fail "has a dynamic interpreter"
fi

if readelf -d "$helper" | grep -q "$SHARED_LIBRARY"; then
  fail "has dynamic dependencies"
fi

exit 0
