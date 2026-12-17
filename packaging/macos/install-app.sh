#!/bin/sh
# Build the Mac .app next to this script's checkout.
# Run on the Mac, from a Terminal window in the graphical session.
# Does not replace the CLI aetherflow binary the live session uses.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
app="$root/packaging/macos/AetherFlow.app"
bin="$root/target/release/aetherflow-gui"
tool="$root/target/release/clipboard-tool"
for f in "$bin" "$tool"; do
  if [ ! -x "$f" ]; then
    echo "missing $f — run: cargo build --release -p aetherflow-gui" >&2
    exit 1
  fi
done
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$root/packaging/icons/macos/Aetherflow-color.icns" "$app/Contents/Resources/AppIcon.icns"
cp "$bin" "$app/Contents/MacOS/aetherflow-gui"
# NSPasteboard helper; without it image copies never leave the Mac.
cp "$tool" "$app/Contents/MacOS/clipboard-tool"
chmod +x "$app/Contents/MacOS/aetherflow-gui" "$app/Contents/MacOS/clipboard-tool"
# The nested helper is still built (background-only, its own bundle id).
# The LaunchAgent does not run it. Local Network privacy is per bundle id,
# and that helper was blocked from the LAN ("No route to host") while the
# main app was allowed. service.rs points the agent at this binary with
# --service. That process sets an accessory activation policy, so it does
# not keep a Dock tile.
helper="$app/Contents/Library/LoginItems/AetherFlow Service.app"
rm -rf "$helper"
mkdir -p "$helper/Contents/MacOS" "$helper/Contents/Resources"
cp "$root/packaging/macos/AetherFlowService-Info.plist" "$helper/Contents/Info.plist"
cp "$root/packaging/icons/macos/Aetherflow-color.icns" "$helper/Contents/Resources/AppIcon.icns"
cp "$bin" "$helper/Contents/MacOS/aetherflow-gui"
cp "$tool" "$helper/Contents/MacOS/clipboard-tool"
chmod +x "$helper/Contents/MacOS/aetherflow-gui" "$helper/Contents/MacOS/clipboard-tool"
# Sign the bundle, and the helper inside it. With a stable local identity the privacy grants survive rebuilds; an
# ad-hoc signature changes with every build and macOS forgets the grants.
kc="$HOME/Library/Keychains/aetherflow-signing.keychain-db"
pwfile="$HOME/.aetherflow-signing/pw"
if [ -f "$kc" ] && [ -f "$pwfile" ]; then
  security unlock-keychain -p "$(cat "$pwfile")" "$kc"
  identity=$(security find-identity -p codesigning "$kc" | awk '/AetherFlow Local Signing/ {print $2; exit}')
fi
if [ -n "${identity:-}" ]; then
  codesign --force --deep -s "$identity" --keychain "$kc" "$helper"
  codesign --force --deep -s "$identity" --keychain "$kc" "$app"
else
  echo "No AetherFlow Local Signing identity; signing ad hoc (privacy grants reset on rebuild)." >&2
  codesign --force --deep -s - "$helper"
  codesign --force --deep -s - "$app"
fi
# This copy has the installed app's bundle id. Left registered, the Dock and
# Launch Services can pick it instead of the installed one, which shows up as
# a blank icon in Recent Apps.
lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
[ -x "$lsregister" ] && "$lsregister" -u "$app" 2>/dev/null || true
echo "Built $app"
echo "Drag AetherFlow.app to /Applications, open it once, then grant"
echo "Accessibility and Input Monitoring to AetherFlow (not target/debug/aetherflow)"
echo "and open it again. macOS does not prompt for that grant by itself."
