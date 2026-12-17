#!/usr/bin/env bash
# Pulls the latest devcmd, builds it and installs it for the current user
# (then restarts the background service). Options are passed to install.sh:
#
#   scripts/update.sh [--no-service] [--no-skill]
set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$REPO"

if [ -t 1 ]; then B=$'\033[1m' Y=$'\033[33m' N=$'\033[0m'; else B='' Y='' N=''; fi

if git rev-parse --abbrev-ref --symbolic-full-name '@{u}' >/dev/null 2>&1; then
    printf '%s▶%s Pulling %s…\n' "$B" "$N" "$(git rev-parse --abbrev-ref '@{u}')"
    if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
        printf '%s!%s local changes in %s – pulling on top of them (git pull --rebase --autostash)\n' "$Y" "$N" "$REPO"
        git pull --rebase --autostash
    else
        git pull --ff-only
    fi
else
    printf '%s!%s branch %s has no upstream – building the local state\n' "$Y" "$N" "$(git branch --show-current)"
fi

exec "$REPO/scripts/install.sh" "$@"
