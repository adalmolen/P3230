#!/bin/sh
# Build Linux binaries that run on any distribution with glibc 2.17 or newer
# (x86_64 and arm64). libasound is linked against a stub with the same
# soname, so the real ALSA library of the user's system is used at run time.
# Needs: rustup, cargo-zigbuild, zig, and libasound2 (for the symbol list).
set -e
cd "$(dirname "$0")/../.."
ALSA=$(ls /usr/lib/x86_64-linux-gnu/libasound.so.2 /usr/lib64/libasound.so.2 2>/dev/null | head -1)
STUB=$(mktemp -d)
{
  nm -D --defined-only "$ALSA" | awk '$2 ~ /[TW]/ {print $3}' | sed 's/@.*//' | grep -v '^_' | sort -u | awk '{print "void " $1 "(void){}"}'
  nm -D --defined-only "$ALSA" | awk '$2 ~ /[DB]/ {print $3}' | sed 's/@.*//' | grep -v '^_' | sort -u | awk '{print "int " $1 ";"}'
} > "$STUB/stub.c"
mkdir -p dist
for pair in x86_64:x86_64 aarch64:arm64; do
  a=${pair%%:*}; name=${pair##*:}
  mkdir -p "$STUB/$a"
  zig cc -target $a-linux-gnu.2.17 -shared -fPIC -Wl,-soname,libasound.so.2 "$STUB/stub.c" -o "$STUB/$a/libasound.so"
  printf 'libdir=%s\nName: alsa\nDescription: stub\nVersion: 1.2\nLibs: -L${libdir} -lasound\nCflags:\n' "$STUB/$a" > "$STUB/$a/alsa.pc"
  rustup target add $a-unknown-linux-gnu
  PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR="$STUB/$a" PKG_CONFIG_PATH= \
    cargo zigbuild --release --bin p3230 --target $a-unknown-linux-gnu.2.17
  d="dist/p3230-linux-$name"
  mkdir -p "$d"
  cp target/$a-unknown-linux-gnu/release/p3230 "$d/p3230"
  cp README.md "$d/HANDLEIDING.md"
  tar -C dist -czf "dist/p3230-linux-$name.tar.gz" "p3230-linux-$name"
done
