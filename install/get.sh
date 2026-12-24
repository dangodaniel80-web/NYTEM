#!/bin/sh
# Installs mynte for the terminal with one line, on a Mac with an Apple chip or on Linux:
#   curl -fsSL https://raw.githubusercontent.com/dangodaniel80-web/triple-m/main/install/get.sh | sh
# It downloads the latest release, checks that it arrived whole, and runs the installer inside it.
# No admin, no sudo, no icon. Read it first: it is short.
set -eu

# Everything is in a function, so a half-downloaded copy of this script does nothing.
main() {
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) name=linux-x64 ;;
    Darwin-arm64) name=macos-arm64 ;;
    *)
      echo "There is no download for $(uname -s) $(uname -m) yet. See \"Build from source\" in the README." >&2
      exit 1
      ;;
  esac
  program=mynte
  file="$program-$name.tar.gz"
  from="https://github.com/dangodaniel80-web/triple-m/releases/latest/download"
  temp=$(mktemp -d)
  trap 'rm -rf "$temp"' EXIT
  cd "$temp"
  echo "Downloading $file"
  if ! curl -fsSL --proto '=https' -o "$file" "$from/$file" 2>/dev/null; then
    # Mynte was called Triple M up to version 0.3.6, and so were its files.
    program=triple-m
    file="$program-$name.tar.gz"
    echo "Trying $file"
  fi
  if [ ! -f "$file" ] && ! curl -fsSL --proto '=https' -o "$file" "$from/$file"; then
    echo "The download did not work, so nothing was installed. Check your internet connection." >&2
    echo "If a new version just came out, its files are still being made: try again in an hour." >&2
    exit 1
  fi
  curl -fsSL --proto '=https' -o "$file.sha256" "$from/$file.sha256"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c "$file.sha256" >/dev/null
  else
    shasum -a 256 -c "$file.sha256" >/dev/null
  fi || { echo "The download is damaged, so nothing was installed. Try again." >&2; exit 1; }
  tar xzf "$file"
  dest="${MYNTE_INSTALL_DIR:-${TRIPLE_M_INSTALL_DIR:-$HOME/.local/bin}}"
  export MYNTE_INSTALL_DIR="$dest" TRIPLE_M_INSTALL_DIR="$dest" MYNTE_NO_ICON=1 TRIPLE_M_NO_ICON=1
  sh "$program/install.sh"
}
main
