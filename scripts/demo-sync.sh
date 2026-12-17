#!/usr/bin/env bash
# Sandbox for trying devcmd's vault sync on a single machine.
#
# Simulates two devices ("pc" and "laptop", each server and client) with
# separate config directories and vault folders under $DEMO (default
# /tmp/devcmd-demo). They are linked with a pairing code like real devices.
# Your real ~/.config/devcmd, your vaults and the real background service are
# never touched.
#
#   scripts/demo-sync.sh start        set up and start both sync services
#   scripts/demo-sync.sh stop         stop the services
#   scripts/demo-sync.sh logs         follow both service logs
#   eval "$(scripts/demo-sync.sh env laptop)"   act as a device in this shell
#   scripts/demo-sync.sh clean        stop and delete everything
set -euo pipefail

DEMO=${DEMO:-/tmp/devcmd-demo}
PORT=${PORT:-19500}
BIN=${DEVCMD:-$(command -v devcmd || echo "$(dirname "$0")/../target/release/devcmd")}

# The demo runs its own service processes; never install the real one.
export DEVCMD_NO_SERVICE=1

device_env() { # <device>
    echo "export XDG_CONFIG_HOME=$DEMO/$1/config XDG_DATA_HOME=$DEMO/$1/data DEVCMD_DEVICE=$1 DEVCMD_NO_SERVICE=1"
}

port_of() { [[ $1 == pc ]] && echo "$PORT" || echo $((PORT + 1)); }

as() { # <device> <args…>
    local d=$1; shift
    env XDG_CONFIG_HOME="$DEMO/$d/config" XDG_DATA_HOME="$DEMO/$d/data" DEVCMD_DEVICE="$d" "$BIN" "$@"
}

stop() {
    for d in pc laptop; do
        if [[ -f $DEMO/$d/pid ]]; then
            kill "$(cat "$DEMO/$d/pid")" 2>/dev/null || true
            rm -f "$DEMO/$d/pid"
        fi
    done
}

start_daemon() { # <device>
    local d=$1
    # Started directly (not via a function) so $! is the devcmd process itself.
    XDG_CONFIG_HOME="$DEMO/$d/config" XDG_DATA_HOME="$DEMO/$d/data" DEVCMD_DEVICE="$d" \
        "$BIN" service run >"$DEMO/$d/sync.log" 2>&1 &
    echo $! >"$DEMO/$d/pid"
}

case ${1:-help} in
start)
    [[ -x $BIN ]] || { echo "devcmd not found – run: cargo install --path ."; exit 1; }
    stop
    for d in pc laptop; do
        mkdir -p "$DEMO/$d/config/devcmd"
        [[ -f $DEMO/$d/config/devcmd/config.toml ]] || cat >"$DEMO/$d/config/devcmd/config.toml" <<EOF
[server]
port = $(port_of "$d")

[sync]
check_secs = 2
quiet_secs = 2
fetch_secs = 5
notify = true
EOF
    done
    # Device "pc": example vault + server.
    VA=$DEMO/pc/Notizen
    if [[ ! -d $VA ]]; then
        mkdir -p "$VA/Daily" "$VA/.obsidian"
        printf '# Willkommen\n\nDiese Notiz liegt auf "pc" und "laptop".\nBearbeite sie auf einem Gerät und sieh zu, wie sie auf dem anderen ankommt.\n' >"$VA/Willkommen.md"
        printf '# Heute\n- [ ] Milch\n' >"$VA/Daily/Heute.md"
        printf 'Status: Entwurf\n' >"$VA/Status.md"
    fi
    start_daemon pc
    start_daemon laptop
    sleep 1
    # Pair both devices once, exactly like on real machines.
    if ! grep -q '^\[\[peer' "$DEMO/laptop/config/devcmd/config.toml" 2>/dev/null; then
        as pc pair >"$DEMO/pair.log" 2>&1 &
        PAIR=$!
        for _ in 1 2 3 4 5 6 7 8 9 10; do
            CODE=$(grep -o 'devcmd pair [0-9]\{6\}' "$DEMO/pair.log" | awk '{print $3}' || true)
            [[ -n ${CODE:-} ]] && break
            sleep 0.3
        done
        echo "Pairing code shown on pc: $CODE"
        as laptop pair "$CODE" --host "127.0.0.1:$PORT"
        wait "$PAIR"
    fi
    # "pc" holds the vault; "laptop" (empty folder) finds and joins it by name.
    as pc vault add "$VA" --name Notizen >/dev/null
    as laptop vault add "$DEMO/laptop/Notizen" --name Notizen >/dev/null
    cat <<EOF
✓ Demo running – two simulated, paired devices (ports $PORT and $((PORT + 1))).

  pc      $DEMO/pc/Notizen       (holds the vault)
  laptop  $DEMO/laptop/Notizen

Try it:
  • Open both folders in Obsidian ("Open folder as vault") or any editor and edit notes.
  • Provoke a conflict – change the same line on both devices within a few seconds:
      echo 'Status: Fertig'    > $DEMO/pc/Notizen/Status.md
      echo 'Status: In Review' > $DEMO/laptop/Notizen/Status.md
    → desktop notification, then resolve it:
      eval "\$($0 env laptop)"
      devcmd vault conflicts        # list
      devcmd vault resolve          # interactive
      devcmd                        # TUI: tab 6 devices, tab 7 conflicts
      devcmd devices                # paired devices
  • Logs:  $0 logs        Stop:  $0 stop        Remove all:  $0 clean
EOF
    ;;
stop)
    stop
    echo "✓ Demo services stopped."
    ;;
logs)
    tail -n 20 -f "$DEMO/pc/sync.log" "$DEMO/laptop/sync.log"
    ;;
env)
    device_env "${2:?usage: $0 env pc|laptop}"
    ;;
clean)
    stop
    rm -rf "$DEMO"
    echo "✓ Removed $DEMO"
    ;;
*)
    sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'
    ;;
esac
