#!/usr/bin/env bash
# Build mod-manager for x86_64 inside an existing glibc distro.
set -euo pipefail

cd "$(dirname "$0")/.."

arch="$(uname -m)"
if [ "$arch" != "x86_64" ]; then
  echo "mod-manager is built for x86_64 only (this machine is ${arch})." >&2
  exit 1
fi

if ! command -v dpkg >/dev/null 2>&1 || ! command -v apt-get >/dev/null 2>&1; then
  echo "Tauri 2 Linux packages are installed with apt. This distro has no apt-get." >&2
  exit 1
fi

packages=(
  libwebkit2gtk-4.1-dev
  build-essential
  curl
  wget
  file
  libxdo-dev
  libssl-dev
  libayatana-appindicator3-dev
  librsvg2-dev
)

missing=()
for pkg in "${packages[@]}"; do
  status="$(dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null || true)"
  if [ "$status" != "install ok installed" ]; then
    missing+=("$pkg")
  fi
done

if [ "${#missing[@]}" -gt 0 ]; then
  sudo apt-get update
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y "${missing[@]}"
fi

# Non-interactive bash skips ~/.bashrc before rustup and nvm are added to PATH.
if [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
fi
if [ -f "${NVM_DIR:-$HOME/.nvm}/nvm.sh" ]; then
  set +u
  # shellcheck disable=SC1091
  source "${NVM_DIR:-$HOME/.nvm}/nvm.sh"
  set -u
fi

if ! command -v npm >/dev/null 2>&1 || ! command -v cargo >/dev/null 2>&1; then
  echo "npm and cargo must already be installed in this distro." >&2
  exit 1
fi

if ! cargo tauri --version >/dev/null 2>&1; then
  cargo install tauri-cli --version "^2.0.0" --locked
fi

windows_node_modules() {
  if compgen -G 'node_modules/.bin/*.cmd' > /dev/null; then
    return 0
  fi
  if [ -d node_modules/@esbuild/win32-x64 ] || [ -d node_modules/@rollup/rollup-win32-x64-msvc ]; then
    return 0
  fi
  return 1
}

if [ ! -d node_modules ]; then
  echo "node_modules is missing. Install Node dependencies inside this distro first." >&2
  exit 1
fi

if windows_node_modules; then
  echo "node_modules was installed on Windows. Refusing that tree." >&2
  echo "Install Node dependencies inside this distro, in a Linux-side copy, then build from there." >&2
  exit 1
fi

npm run build
cargo tauri build

echo "Built mod-manager for x86_64."
echo "Arch: if the binary will not open, install webkit2gtk-4.1."
