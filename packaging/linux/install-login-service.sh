#!/usr/bin/env bash
# Install the pre-login AetherFlow client (run with sudo, from a checkout
# where `cargo build --release` has been done, or pass the binary path).
# Usage: sudo ./install-login-service.sh [user] [path/to/aetherflow]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
user=${1:-${SUDO_USER:-}}
bin=${2:-$here/../../target/release/aetherflow}
[ -n "$user" ] && [ "$(id -u)" = 0 ] || { echo "run with sudo, as: sudo $0 [user] [binary]" >&2; exit 1; }
[ -x "$bin" ] || { echo "no aetherflow binary at $bin" >&2; exit 1; }
install -Dm755 "$bin" /usr/local/bin/aetherflow
install -Dm755 "$here/aetherflow-login-client" /usr/local/bin/aetherflow-login-client
sed "s/@USER@/$user/" "$here/aetherflow-login.service" > /etc/systemd/system/aetherflow-login.service
systemctl daemon-reload
systemctl enable --now aetherflow-login.service
echo "Installed. It only runs while nobody is logged in; a login screen needs autologin turned off."
