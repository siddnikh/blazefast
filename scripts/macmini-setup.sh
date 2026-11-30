#!/bin/bash
# Build this fork, install it in ~/Applications and keep it running in the
# menu bar through a LaunchAgent, for a Mac that stays on.
#
#   scripts/macmini-setup.sh "<code-signing identity>" [--yes]
#
# The identity is a self-signed code-signing certificate in your login
# keychain. A fixed identity keeps the Keychain's "Always Allow" answers for
# ZapFast's database keys valid across rebuilds; an ad-hoc signature changes
# with every build, so macOS would ask again after each one. To make one:
#
#   1. Open Keychain Access, then Keychain Access > Certificate Assistant >
#      Create a Certificate...
#   2. Name: for example "ZapFast Local Signing". Identity Type: Self-Signed
#      Root. Certificate Type: Code Signing. Create, then Done.
#   3. Pass that name to this script.
#
# Running it again rebuilds and reinstalls; nothing is done twice. It asks
# before it starts (--yes skips that), and always before the one step that
# needs sudo (pmset), which it skips when nobody is there to answer.
# It never installs anything system-wide.
set -euo pipefail

label=rocks.zapfast.fork.agent
bundle_id=me.paolino.fastsapp
login_item_label="$bundle_id.autostart"
root="$(cd "$(dirname "$0")/.." && pwd)"
app="$HOME/Applications/ZapFast.app"
build_app="$root/target/macmini/ZapFast.app"
agent="$HOME/Library/LaunchAgents/$label.plist"
logs="$HOME/Library/Logs/ZapFast"
domain="gui/$(id -u)"

identity=""
assume_yes=false
for argument in "$@"; do
    case "$argument" in
        --yes) assume_yes=true ;;
        -h | --help)
            sed -n '2,/^set -euo/{/^#/p;}' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *) identity="$argument" ;;
    esac
done

if [ "$(uname -s)" != Darwin ]; then
    echo "This script sets up macOS only." >&2
    exit 1
fi
if [ -z "$identity" ]; then
    echo "Usage: $0 \"<code-signing identity>\" [--yes]   (see --help)" >&2
    exit 1
fi
if ! security find-identity -p codesigning | grep -qF "\"$identity\""; then
    echo "No code-signing identity named \"$identity\" in your keychains." >&2
    echo "Create one as described in --help, then run this again." >&2
    exit 1
fi

ask() {
    local answer
    read -r -p "$1 [y/N] " answer
    [ "$answer" = y ] || [ "$answer" = Y ]
}

confirm() {
    $assume_yes || ask "$1"
}

if launchctl print "$domain/$login_item_label" >/dev/null 2>&1; then
    echo "ZapFast's own Start at login is on, and it would start a second copy" >&2
    echo "alongside the LaunchAgent. Turn it off in ZapFast's Settings (Start at" >&2
    echo "login), or under System Settings > General > Login Items, then run this again." >&2
    exit 1
fi
if [ -f "$HOME/Library/LaunchAgents/me.paolino.zapfast.plist" ]; then
    echo "An older ZapFast login item is in ~/Library/LaunchAgents/me.paolino.zapfast.plist." >&2
    echo "ZapFast turns it into Start at login when it starts; remove the file first." >&2
    exit 1
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"

cat <<PLAN
This will:
  1. Build ZapFast $version in release mode (cargo build --release --locked).
  2. Bundle it with packaging/macos/bundle.sh into
     $build_app
     and sign it with "$identity".
  3. Stop the LaunchAgent $label if it is loaded, and quit a running ZapFast.
  4. Replace $app with the new build.
  5. Install $agent
     (logs in $logs) and load it with launchctl bootstrap $domain.
  6. Offer to set the Mac to never sleep and to restart after a power failure
     (sudo pmset), which you can decline.
PLAN
confirm "Continue?" || exit 1

echo "==> Building"
(cd "$root" && cargo build --release --locked)

echo "==> Bundling and signing"
mkdir -p "$(dirname "$build_app")"
"$root/packaging/macos/bundle.sh" "$root/target/release/zapfast" "$build_app" "$version" >/dev/null
# bundle.sh's own CODESIGN_IDENTITY path asks Apple for a timestamp, which a
# self-signed certificate cannot get, so sign over its ad-hoc signature here.
codesign --force --entitlements "$root/packaging/macos/entitlements.plist" \
    --sign "$identity" "$build_app"
codesign --verify --strict "$build_app"

echo "==> Stopping the running copy"
if launchctl print "$domain/$label" >/dev/null 2>&1; then
    launchctl bootout "$domain/$label" || true
fi
if pgrep -x zapfast >/dev/null; then
    osascript -e "tell application id \"$bundle_id\" to quit" >/dev/null 2>&1 || true
    for _ in $(seq 1 20); do
        pgrep -x zapfast >/dev/null || break
        sleep 0.5
    done
    if pgrep -x zapfast >/dev/null; then
        echo "ZapFast is still running. Quit it from its menu, then run this again." >&2
        exit 1
    fi
fi

echo "==> Installing $app"
mkdir -p "$HOME/Applications"
rm -rf "$app"
ditto "$build_app" "$app"

echo "==> Installing the LaunchAgent"
mkdir -p "$HOME/Library/LaunchAgents" "$logs"
sed -e "s|__APP__|$app|g" -e "s|__HOME__|$HOME|g" \
    "$root/packaging/macos/$label.plist" >"$agent"
plutil -lint "$agent" >/dev/null
launchctl bootstrap "$domain" "$agent"
echo "ZapFast is running in the menu bar. Its own log is"
echo "~/Library/Application Support/me.paolino.zapfast/zapfast.log; what it prints"
echo "before logging starts, a crash included, goes to $logs/agent.log."

settings="$(pmset -g)"
if grep -qE '^ *sleep +0( |$)' <<<"$settings" && grep -qE '^ *autorestart +1' <<<"$settings" \
    && grep -qE '^ *womp +1' <<<"$settings"; then
    echo "The Mac already never sleeps and restarts after a power failure."
elif [ -t 0 ] && ask "Run 'sudo pmset -a sleep 0 autorestart 1 womp 1' (never sleep, restart after a power failure, wake for network access)?"; then
    sudo pmset -a sleep 0 autorestart 1 womp 1
else
    echo "Left the power settings as they are."
fi

cat <<'AFTER'

Done. Two things the script cannot do for you:
  - The first start asks for the login keychain's password for ZapFast's
    database keys. Choose "Always Allow" so later starts and rebuilds signed
    with the same identity do not ask again.
  - After a power cut nothing runs until someone logs in: see FORK.md about
    FileVault and automatic login.
AFTER
