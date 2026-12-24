#!/bin/sh
# Installs nytem for your user only (no admin, no sudo). Run it from the folder you unpacked.
# It copies the program to ~/.local/bin, tells you if that folder is not on your PATH yet, and adds
# a Nytem icon that opens it in your browser. Set NYTEM_NO_ICON=1 to leave the icon out.
# Read it first: it is short.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
dest="${NYTEM_INSTALL_DIR:-${TRIPLE_M_INSTALL_DIR:-$HOME/.local/bin}}"

if [ ! -f "$here/nytem" ]; then
  echo "nytem was not found next to this script ($here). Unpack the whole download first." >&2
  exit 1
fi

mkdir -p "$dest"
cp "$here/nytem" "$dest/nytem"
chmod +x "$dest/nytem"
# A program downloaded in a browser on a Mac is marked as quarantined; this clears the mark
# for this one file, which you chose to install.
if command -v xattr >/dev/null 2>&1; then
  xattr -d com.apple.quarantine "$dest/nytem" 2>/dev/null || true
fi

echo "Installed: $dest/nytem"
# Nytem was called Triple M before. Whoever has that one can go on typing triple-m.
if [ -f "$dest/triple-m" ]; then
  ln -sf nytem "$dest/triple-m"
  echo "Triple M is now Nytem. The command triple-m still works, and opens Nytem."
fi

# The icon. On a Mac it is a small app in the Applications folder of your home folder.
mac_icon() {
  app="$HOME/Applications/Nytem.app"
  # The icon from before the new name, and only if this installer made it.
  old="$HOME/Applications/Triple M.app"
  if grep -qs 'io.github.dangodaniel80-web.triple-m' "$old/Contents/Info.plist"; then rm -rf "$old"; fi
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" || return 1
  cp "$here/nytem.icns" "$app/Contents/Resources/nytem.icns" || return 1
  cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Nytem</string>
  <key>CFBundleIdentifier</key><string>io.github.dangodaniel80-web.nytem</string>
  <key>CFBundleExecutable</key><string>open-window</string>
  <key>CFBundleIconFile</key><string>nytem</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSUIElement</key><true/>
</dict></plist>
PLIST
  quoted=$(printf '%s' "$dest/nytem" | sed "s/'/'\\\\''/g")
  {
    printf '#!/bin/bash\n'
    printf "export NYTEM_APP='%s'\n" "$quoted"
    cat <<'LAUNCH'
# An app opened from an icon does not get your terminal's PATH, so tools such as npm and cargo
# would not be found. Starting through your login shell brings it back.
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:$HOME/.cargo/bin"
case "${SHELL:-}" in */zsh|*/bash|*/fish) ;; *) SHELL=/bin/bash ;; esac
cd "$HOME" || exit 1
# In a process group of its own, so it goes on when this script ends and the icon works again.
set -m
nohup "$SHELL" -lc 'exec "$NYTEM_APP" window' </dev/null >/dev/null 2>&1 &
LAUNCH
  } > "$app/Contents/MacOS/open-window"
  chmod +x "$app/Contents/MacOS/open-window"
  xattr -cr "$app" 2>/dev/null || true
  echo "Added the icon: Nytem, in the Applications folder of your home folder"
}

# On Linux it is an entry in the applications menu.
linux_icon() {
  data="${XDG_DATA_HOME:-$HOME/.local/share}"
  # The icon from before the new name.
  rm -f "$data/applications/triple-m.desktop" "$data/icons/hicolor/256x256/apps/triple-m.png"
  mkdir -p "$data/applications" "$data/icons/hicolor/256x256/apps" || return 1
  cp "$here/nytem.png" "$data/icons/hicolor/256x256/apps/nytem.png" || return 1
  quoted=$(printf '%s' "$dest/nytem" | sed 's/[\\"`$]/\\\\&/g; s/%/%%/g')
  cat > "$data/applications/nytem.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Nytem
Comment=An AI agent that proves its work or puts your files back
Exec="$quoted" window
Icon=nytem
Terminal=false
Categories=Development;
DESKTOP
  echo "Added the icon: Nytem, in your applications menu"
}

icon=no
if [ -z "${NYTEM_NO_ICON:-}" ]; then
  # Without the icon the program still works, so a problem here does not stop the install.
  if [ "$(uname -s)" = Darwin ]; then add=mac_icon; else add=linux_icon; fi
  if "$add"; then icon=yes; else echo "The icon could not be added. The program itself is installed." >&2; fi
fi
case ":$PATH:" in
  *":$dest:"*) ;;
  *)
    echo
    echo "$dest is not on your PATH yet. Add this line to your shell profile (for example ~/.profile), then open a new terminal:"
    echo "  export PATH=\"$dest:\$PATH\""
    ;;
esac
echo
if [ "$icon" = yes ]; then
  echo "Open Nytem from its icon. It opens in your browser and asks for your free Groq key once."
  echo "Prefer the terminal?"
fi
echo "Next: run   nytem setup   (asks for your free Groq key once)"
echo "Then:       nytem doctor  (checks everything)"
