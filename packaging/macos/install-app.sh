#!/bin/sh
# Build the Mac .app next to this script's checkout.
# Run on the Mac, from a Terminal window in the graphical session.
# Does not replace the CLI aetherflow binary the live session uses.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
app="$root/packaging/macos/AetherFlow.app"
bin="$root/target/release/aetherflow-gui"
if [ ! -x "$bin" ]; then
  echo "missing $bin — run: cargo build --release -p aetherflow-gui" >&2
  exit 1
fi
mkdir -p "$app/Contents/MacOS"
cp "$bin" "$app/Contents/MacOS/aetherflow-gui"
chmod +x "$app/Contents/MacOS/aetherflow-gui"
echo "Built $app"
echo "Drag AetherFlow.app to /Applications, open it once, then grant"
echo "Accessibility and Input Monitoring to AetherFlow (not target/debug/aetherflow)"
echo "and open it again. macOS does not prompt for that grant by itself."
