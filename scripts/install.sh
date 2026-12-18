#!/usr/bin/env bash
# Installs devcmd for the current user, so that `devcmd` works in every new
# terminal. Uses the prebuilt release binary when there is one for this
# platform (no Rust needed); builds from source otherwise or with --source.
#
#   curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
#   scripts/install.sh                 inside a checkout: build that checkout
#   scripts/install.sh --source        build from source (clones if needed)
#   scripts/install.sh --no-service    do not touch the background service
#   scripts/install.sh --no-skill      do not install the AI agent skill
#
# Environment:
#   DEVCMD_BIN_DIR   install directory (default: ~/.local/bin for release
#                    binaries, ~/.cargo/bin for source builds)
#   DEVCMD_VERSION   release to install, e.g. v0.2.0 (default: the latest)
#   DEVCMD_SRC       where to clone for source builds (~/.local/src/devcmd)
#   DEVCMD_REPO      repository to clone (default: github.com/bbenouarets/devcmd)
#   DEVCMD_BRANCH    branch to clone (default: the repository's default branch)
#
# Compatible with the bash 3.2 that ships with macOS.
set -euo pipefail

GITHUB=bbenouarets/devcmd
SERVICE=1
SKILL=1
SOURCE=0
for arg in "$@"; do
    case $arg in
    --no-service) SERVICE=0 ;;
    --no-skill) SKILL=0 ;;
    --source) SOURCE=1 ;;
    -h | --help)
        sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'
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
SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" 2>/dev/null && pwd || pwd)
REPO=$(cd "$SCRIPT_DIR/.." && pwd)
IN_CHECKOUT=0
if [ -f "$REPO/Cargo.toml" ] && grep -q '^name = "devcmd"' "$REPO/Cargo.toml"; then
    IN_CHECKOUT=1
fi
BIN=''
SKILL_SRC=''
UPDATE_HINT=''

# ---------------------------------------------------------------- release binary
install_release() {
    local os arch asset tag base tmp sum want
    case $OS in
    Darwin) os=macos ;;
    Linux) os=linux ;;
    *) return 1 ;;
    esac
    case $(uname -m) in
    x86_64 | amd64) arch=x86_64 ;;
    arm64 | aarch64) arch=aarch64 ;;
    *) return 1 ;;
    esac
    command -v curl >/dev/null 2>&1 || return 1
    asset="devcmd-$os-$arch.tar.gz"
    tag=${DEVCMD_VERSION:-}
    if [ -n "$tag" ]; then
        base="https://github.com/$GITHUB/releases/download/$tag"
    else
        base="https://github.com/$GITHUB/releases/latest/download"
    fi
    tmp=$(mktemp -d)
    step "Downloading $asset${tag:+ ($tag)}…"
    if ! curl -fsSL --retry 2 -o "$tmp/$asset" "$base/$asset" || ! curl -fsSL --retry 2 -o "$tmp/SHA256SUMS" "$base/SHA256SUMS"; then
        rm -rf "$tmp"
        return 1
    fi
    want=$(awk -v f="$asset" '$2 == f || $2 == "*"f { print $1 }' "$tmp/SHA256SUMS")
    if command -v sha256sum >/dev/null 2>&1; then
        sum=$(sha256sum "$tmp/$asset" | awk '{print $1}')
    else
        sum=$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')
    fi
    if [ -z "$want" ] || [ "$sum" != "$want" ]; then
        rm -rf "$tmp"
        die "checksum mismatch for $asset – nothing was installed"
    fi
    tar -xzf "$tmp/$asset" -C "$tmp"
    [ -x "$tmp/devcmd" ] || die "$asset does not contain devcmd"

    local dir=${DEVCMD_BIN_DIR:-}
    if [ -z "$dir" ]; then
        # Replace an existing installation in place, else ~/.local/bin.
        local existing
        existing=$(command -v devcmd 2>/dev/null || true)
        case $existing in
        "$HOME"/*) dir=$(dirname "$existing") ;;
        *) dir=$HOME/.local/bin ;;
        esac
    fi
    mkdir -p "$dir"
    BIN="$dir/devcmd"
    # Copy then rename: replacing a binary in place can break running copies
    # (and macOS code signature checks).
    cp "$tmp/devcmd" "$BIN.new"
    chmod 755 "$BIN.new"
    mv -f "$BIN.new" "$BIN"
    if [ -f "$tmp/SKILL.md" ]; then
        mkdir -p "${XDG_DATA_HOME:-$HOME/.local/share}/devcmd"
        SKILL_SRC="${XDG_DATA_HOME:-$HOME/.local/share}/devcmd/SKILL.md"
        cp "$tmp/SKILL.md" "$SKILL_SRC"
    fi
    rm -rf "$tmp"
    UPDATE_HINT="devcmd update"
    return 0
}

# ---------------------------------------------------------------- source build
install_source() {
    if [ "$IN_CHECKOUT" = 0 ]; then
        command -v git >/dev/null 2>&1 || die "git is required (macOS: xcode-select --install, Linux: your package manager)"
        DEVCMD_REPO=${DEVCMD_REPO:-https://github.com/$GITHUB.git}
        REPO=${DEVCMD_SRC:-$HOME/.local/src/devcmd}
        if [ -d "$REPO/.git" ]; then
            step "Updating $REPO"
            git -C "$REPO" pull --ff-only
        else
            step "Cloning into $REPO"
            mkdir -p "$(dirname "$REPO")"
            git clone ${DEVCMD_BRANCH:+--branch "$DEVCMD_BRANCH"} "$DEVCMD_REPO" "$REPO"
        fi
        # Continue with the script of that checkout (it may be newer).
        exec bash "$REPO/scripts/install.sh" "$@"
    fi

    if [ "$OS" = Darwin ] && ! xcode-select -p >/dev/null 2>&1; then
        step "Installing the Xcode Command Line Tools (git, compiler)…"
        xcode-select --install >/dev/null 2>&1 || true
        die "finish the installation in the dialog that just opened, then run this script again"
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

    step "Building devcmd (release)…"
    if [ -n "${DEVCMD_BIN_DIR:-}" ]; then
        (cd "$REPO" && cargo build --release --locked)
        mkdir -p "$DEVCMD_BIN_DIR"
        BIN="$DEVCMD_BIN_DIR/devcmd"
        cp "$REPO/target/release/devcmd" "$BIN.new"
        chmod 755 "$BIN.new"
        mv -f "$BIN.new" "$BIN"
    else
        # Reuses the checkout's target dir, so updates build incrementally.
        cargo install --path "$REPO" --locked --force --target-dir "$REPO/target" --quiet
        BIN="${CARGO_HOME:-$HOME/.cargo}/bin/devcmd"
    fi
    SKILL_SRC=$REPO/skills/devcmd/SKILL.md
    UPDATE_HINT="$REPO/scripts/update.sh"
}

if [ "$IN_CHECKOUT" = 1 ] || [ "$SOURCE" = 1 ]; then
    install_source "$@"
elif ! install_release; then
    warn "no prebuilt devcmd for $OS/$(uname -m) (or download failed) – building from source"
    install_source "$@"
fi
[ -x "$BIN" ] || die "installation finished but $BIN is missing"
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
if [ "$SKILL" = 1 ] && [ -n "$SKILL_SRC" ] && [ -f "$SKILL_SRC" ]; then
    for base in "$HOME/.claude" "$HOME/.codex"; do
        if [ -d "$base" ]; then
            mkdir -p "$base/skills/devcmd"
            cp "$SKILL_SRC" "$base/skills/devcmd/SKILL.md"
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
  devcmd handoff <device>     continue the current work on another device
${D}Update later with: $UPDATE_HINT${N}
EOF
