#!/usr/bin/env bash
# Run once as root in Ubuntu/WSL2. Builds themselves always run as chemgame.
set -euo pipefail
if [[ $(id -u) != 0 ]]; then echo 'Run setup with wsl -d Ubuntu -u root -- bash tools/setup-linux-build.sh' >&2; exit 1; fi
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y podman uidmap slirp4netns fuse-overlayfs curl ca-certificates git python3 xz-utils lib32gcc-s1 lib32stdc++6
if ! id chemgame >/dev/null 2>&1; then useradd --create-home --shell /bin/bash chemgame; fi
if ! grep -q '^chemgame:' /etc/subuid; then usermod --add-subuids 100000-165535 --add-subgids 100000-165535 chemgame; fi
uid=$(id -u chemgame)
install -d -m 700 -o chemgame -g chemgame "/run/user/$uid"
loginctl enable-linger chemgame
echo 'Linux build account: chemgame (no password or sudo required; use wsl -u root for administration).'
runuser -u chemgame -- env XDG_RUNTIME_DIR="/run/user/$uid" podman --cgroup-manager=cgroupfs info --format '{{.Host.Security.Rootless}}'
