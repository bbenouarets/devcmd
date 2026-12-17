#!/usr/bin/env bash
# Builds devcmd from source and installs it for the current user, so that
# `devcmd` works in every new terminal. Made for macOS, works on Linux too.
#
#   scripts/install.sh                 build + install (+ refresh the service)
#   scripts/install.sh --no-service    do not touch the background service
#   scripts/install.sh --no-skill      do not install the AI agent skill
#
# Not cloned yet? The script clones the repository itself:
#   curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
#
# Environment:
#   DEVCMD_BIN_DIR   install directory (default: ~/.cargo/bin via cargo install)
#   DEVCMD_SRC       where to clone when run outside a checkout (~/.local/src/devcmd)
#   DEVCMD_REPO      repository to clone (default: github.com/bbenouarets/devcmd)
#   DEVCMD_BRANCH    branch to clone (default: the repository's default branch)
#
# Compatible with the bash 3.2 that ships with macOS.
set -euo pipefail

SERVICE=1
SKILL=1
for arg in "$@"; do
    case $arg in
    --no-service) SERVICE=0 ;;
    --no-skill) SKILL=0 ;;
    -h | --help)
        sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'
        exit 0
        ;;
    *)
        echo "unknown option: $arg" >&2
        exit 2
        ;;
    esac
done

if [ -t 1 ]; then
    B=$'\033[1m' G=$'\033[32m' Y=$'\033[33m' R=$'\033[31m' D=$'\033[2m' N=$'\033[0m'
else
    B='' G='' Y='' R='' D='' N=''
fi
step() { printf '%s▶%s %s\n' "$B" "$N" "$*"; }
ok() { printf '%s✓%s %s\n' "$G" "$N" "$*"; }
warn() { printf '%s!%s %s\n' "$Y" "$N" "$*"; }
die() {
    printf '%serror:%s %s\n' "$R" "$N" "$*" >&2
    exit 1
}

OS=$(uname -s)

# ---------------------------------------------------------------- source
SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" 2>/dev/null && pwd || pwd)
REPO=$(cd "$SCRIPT_DIR/.." && pwd)
if [ ! -f "$REPO/Cargo.toml" ] || ! grep -q '^name = "devcmd"' "$REPO/Cargo.toml"; then
    # Started outside a checkout (e.g. downloaded on its own): clone first.
    DEVCMD_REPO=${DEVCMD_REPO:-https://github.com/bbenouarets/devcmd.git}
    REPO=${DEVCMD_SRC:-$HOME/.local/src/devcmd}
    if [ -d "$REPO/.git" ]; then
        step "Updating $REPO"
        git -C "$REPO" pull --ff-only
    else
        step "Cloning into $REPO"
        mkdir -p "$(dirname "$REPO")"
        git clone ${DEVCMD_BRANCH:+--branch "$DEVCMD_BRANCH"} "$DEVCMD_REPO" "$REPO"
    fi
    exec bash "$REPO/scripts/install.sh" "$@"
fi

# ---------------------------------------------------------------- prerequisites
if [ "$OS" = Darwin ]; then
    if ! xcode-select -p >/dev/null 2>&1; then
        step "Installing the Xcode Command Line Tools (git, compiler)…"
        xcode-select --install >/dev/null 2>&1 || true
        die "finish the installation in the dialog that just opened, then run this script again"
    fi
fi
command -v git >/dev/null 2>&1 || die "git is required (macOS: xcode-select --install, Linux: your package manager)"

if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null 2>&1; then
    step "Installing Rust (rustup, for your user only)…"
    command -v curl >/dev/null 2>&1 || die "curl is required to install Rust"
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi
ok "$(cargo --version)"

# ---------------------------------------------------------------- build + install
step "Building devcmd (release)…"
if [ -n "${DEVCMD_BIN_DIR:-}" ]; then
    (cd "$REPO" && cargo build --release --locked)
    mkdir -p "$DEVCMD_BIN_DIR"
    BIN="$DEVCMD_BIN_DIR/devcmd"
    # Copy then rename: replacing a binary in place can break running copies
    # (and macOS code signature checks).
    cp "$REPO/target/release/devcmd" "$BIN.new"
    chmod 755 "$BIN.new"
    mv -f "$BIN.new" "$BIN"
else
    # Reuses the checkout's target dir, so updates build incrementally.
    cargo install --path "$REPO" --locked --force --target-dir "$REPO/target" --quiet
    BIN="${CARGO_HOME:-$HOME/.cargo}/bin/devcmd"
fi
[ -x "$BIN" ] || die "build finished but $BIN is missing"
ok "installed $("$BIN" --version) → $BIN"

# ---------------------------------------------------------------- PATH
BIN_DIR=$(dirname "$BIN")
case ":$PATH:" in
*":$BIN_DIR:"*) ;;
*)
    case $(basename "${SHELL:-}") in
    zsh) RC=$HOME/.zshrc ;;
    bash) if [ "$OS" = Darwin ]; then RC=$HOME/.bash_profile; else RC=$HOME/.bashrc; fi ;;
    fish) RC='' ;;
    *) RC=$HOME/.profile ;;
    esac
    if [ -z "$RC" ]; then
        warn "add $BIN_DIR to your PATH: fish_add_path $BIN_DIR"
    elif ! grep -qs "$BIN_DIR" "$RC"; then
        # shellcheck disable=SC2016 # $PATH is meant literally
        printf '\n# devcmd\nexport PATH="%s:$PATH"\n' "$BIN_DIR" >>"$RC"
        ok "added $BIN_DIR to PATH in $RC (open a new terminal)"
    fi
    export PATH="$BIN_DIR:$PATH"
    ;;
esac
FOUND=$(command -v devcmd || true)
if [ -n "$FOUND" ] && [ "$FOUND" != "$BIN" ]; then
    warn "another devcmd comes first in your PATH: $FOUND"
    warn "remove it, or it shadows the new one ($BIN)"
fi

# ---------------------------------------------------------------- service
if [ "$SERVICE" = 1 ]; then
    if [ "$OS" = Darwin ]; then
        UNIT=$HOME/Library/LaunchAgents/dev.devcmd.plist
    else
        UNIT=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/devcmd.service
    fi
    if [ -f "$UNIT" ]; then
        step "Restarting the background service with the new binary…"
        "$BIN" service install >/dev/null && ok "background service restarted"
    else
        ok "the background service sets itself up the first time you run devcmd"
    fi
fi

# ---------------------------------------------------------------- AI agent skill
if [ "$SKILL" = 1 ]; then
    SRC_SKILL=$REPO/.claude/skills/devcmd/SKILL.md
    for base in "$HOME/.claude" "$HOME/.codex"; do
        if [ -d "$base" ] && [ -f "$SRC_SKILL" ]; then
            mkdir -p "$base/skills/devcmd"
            cp "$SRC_SKILL" "$base/skills/devcmd/SKILL.md"
            ok "agent skill installed → $base/skills/devcmd/"
        fi
    done
fi

cat <<EOF

${B}Ready.${N} Next steps:
  devcmd                      open the git TUI in a repository
  devcmd pair                 link with another device (shows a code)
  devcmd pair <code>          … on the other device
  devcmd vault add <folder>   sync an Obsidian vault
  devcmd build --on <device>  build Go/Rust/C# on a paired device
${D}Update later with: $REPO/scripts/update.sh${N}
EOF
