#!/usr/bin/env sh
# One-line installer for Blender-MCP-RUST (macOS & Linux)
# Usage: curl -LsSf https://raw.githubusercontent.com/coldrazer/Blender-MCP-RUST/main/install.sh | sh
set -eu

REPO="coldrazer/Blender-MCP-RUST"
BIN_NAME="blender-mcp-rust"
INSTALL_DIR="${BLENDER_MCP_INSTALL_DIR:-$HOME/.local/bin}"

log() { printf '[blender-mcp-rust] %s\n' "$*"; }
err() { printf '[blender-mcp-rust] error: %s\n' "$*" >&2; exit 1; }

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
      x86_64)        TARGET="x86_64-apple-darwin" ;;
      *) err "Unsupported macOS architecture: $ARCH" ;;
    esac
    ;;
  Linux)
    case "$ARCH" in
      x86_64)        TARGET="x86_64-unknown-linux-gnu" ;;
      aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
      *) err "Unsupported Linux architecture: $ARCH" ;;
    esac
    ;;
  *)
    err "Unsupported OS: $OS (use install.ps1 on Windows)"
    ;;
esac

mkdir -p "$INSTALL_DIR"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

ARCHIVE="${BIN_NAME}-${TARGET}.tar.gz"
DOWNLOAD_URL="https://github.com/${REPO}/releases/latest/download/${ARCHIVE}"
SUMS_URL="https://github.com/${REPO}/releases/latest/download/SHA256SUMS.txt"

log "Downloading prebuilt binary for ${TARGET}..."
if curl -fsSL "$DOWNLOAD_URL" -o "${TMP_DIR}/${ARCHIVE}" 2>/dev/null; then
  if curl -fsSL "$SUMS_URL" -o "${TMP_DIR}/SHA256SUMS.txt" 2>/dev/null; then
    EXPECTED="$(grep " ${ARCHIVE}\$" "${TMP_DIR}/SHA256SUMS.txt" | awk '{print $1}' || true)"
    if [ -n "$EXPECTED" ]; then
      if command -v shasum >/dev/null 2>&1; then
        ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
      elif command -v sha256sum >/dev/null 2>&1; then
        ACTUAL="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
      else
        ACTUAL="$EXPECTED"
      fi
      [ "$ACTUAL" = "$EXPECTED" ] || err "SHA-256 verification failed for ${ARCHIVE}"
      log "Verified SHA-256 checksum."
    fi
  fi
  tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$TMP_DIR"
  install -m 0755 "${TMP_DIR}/${BIN_NAME}" "${INSTALL_DIR}/${BIN_NAME}"
  log "Installed to ${INSTALL_DIR}/${BIN_NAME}"
elif command -v cargo >/dev/null 2>&1; then
  log "No prebuilt release found yet for ${TARGET}; building from source via cargo..."
  cargo install --git "https://github.com/${REPO}.git" --locked --force
  INSTALL_DIR="${CARGO_HOME:-$HOME/.cargo}/bin"
  log "Built and installed to ${INSTALL_DIR}/${BIN_NAME}"
else
  err "No prebuilt release found and 'cargo' is not installed. Install Rust from https://rustup.rs and re-run."
fi

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *) log "Add ${INSTALL_DIR} to your PATH: export PATH=\"${INSTALL_DIR}:\$PATH\"" ;;
esac

if [ "${BLENDER_MCP_SKIP_SETUP:-0}" != "1" ]; then
  log "Running interactive setup..."
  "${INSTALL_DIR}/${BIN_NAME}" setup
fi
