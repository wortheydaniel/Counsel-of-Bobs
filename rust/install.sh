#!/usr/bin/env bash
# Builds bobs and makes the `bobs` command work from any folder. Safe to run again, also to update.
#   ./install.sh               set it up; asks whether bobs-watch should start when you log in
#   ./install.sh --login       the same, and yes to that      (--no-login: and no)
#   ./install.sh --remove      take the command away; your settings, chats and jobs stay
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
HERE="$(pwd -P)"
BIN="$HERE/target/release/bobs"
LINK="$HOME/.local/bin/bobs"
ROOT="${BOBS_HOME:-$HOME/bobs}"
CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}"

LOGIN="" REMOVE=""
for a in "$@"; do
  case "$a" in
    --login) LOGIN=y ;;
    --no-login) LOGIN=n ;;
    --remove) REMOVE=1 ;;
    *) echo "I don't know $a."; sed -n '2,5p' "$HERE/install.sh"; exit 1 ;;
  esac
done

[ "$(uname -s)" = Linux ] || { echo "bobs runs on Linux only."; exit 1; }
[ "$(id -u)" != 0 ] || { echo "Run this as yourself, not as root."; exit 1; }

# Never take over a program or another copy.
if [ -e "$LINK" ] || [ -L "$LINK" ]; then
  if [ "$(readlink "$LINK" || true)" != "$BIN" ]; then
    echo "$LINK is already there and isn't this copy, so nothing was changed."
    echo "Remove it yourself if you don't need it, then run this again."
    exit 1
  fi
fi

# Don't install next to an active earlier bobs daemon/service.
if [ -z "$REMOVE" ]; then
  if [ -e "$CONFIG/systemd/user/bobs.service" ] || pgrep -f 'bobs daemon' >/dev/null 2>&1; then
    echo "An existing bobs setup is still active (bobs.service or a running 'bobs daemon'), so nothing was changed."
    echo "Turn it off first:"
    echo "  bobs service off"
    echo "  bobs shutdown"
    echo "Your existing projects and chats stay in ~/.config/bobs and ~/.local/share/bobs."
    exit 1
  fi
fi

if [ -n "$REMOVE" ]; then
  if [ -d "$ROOT/.locks" ]; then
    for lockfile in "$ROOT/.locks/"*" works"; do
      [ -e "$lockfile" ] || continue
      if command -v flock >/dev/null && ! flock -n "$lockfile" true 2>/dev/null; then
        echo "An agent is still working ($lockfile). Wait for it, or send /stop first."
        exit 1
      fi
    done
  fi
  if [ -x "$BIN" ]; then
    case "$("$BIN" service)" in
      on*) "$BIN" service off ;;
    esac
  fi
  rm -f "$LINK"
  echo "Removed. Still there, for you to keep or delete:"
  echo "  $ROOT   settings, chats, jobs and lessons"
  echo "  $HERE"
  exit 0
fi

export PATH="$PATH:$HOME/.cargo/bin"
missing=()
command -v cc >/dev/null || missing+=(gcc)
if [ ${#missing[@]} -gt 0 ]; then
  echo "Install these first, then run this again:"
  if   command -v dnf    >/dev/null; then echo "  sudo dnf install ${missing[*]}"
  elif command -v apt    >/dev/null; then echo "  sudo apt install ${missing[*]/gcc/build-essential}"
  elif command -v pacman >/dev/null; then echo "  sudo pacman -S ${missing[*]}"
  elif command -v zypper >/dev/null; then echo "  sudo zypper install ${missing[*]}"
  else echo "  ${missing[*]}"; fi
  exit 1
fi
command -v cargo >/dev/null || { echo "Install Rust first, from https://rustup.rs, then run this again."; exit 1; }

echo "Building. The first time takes a few minutes at most."
CARGO_BUILD_WARNINGS=allow cargo build --release --locked --offline
mkdir -p "$(dirname "$LINK")"
ln -sfn "$BIN" "$LINK"

case "$("$BIN" service)" in off*) ON="" ;; *) ON=1 ;; esac
if [ -z "$LOGIN$ON" ] && [ -t 0 ]; then
  read -r -p "Start bobs-watch when you log in? Agents only answer messages while it runs. [Y/n] " LOGIN
  case "$LOGIN" in [Nn]*) LOGIN=n ;; *) LOGIN=y ;; esac
fi
case "$LOGIN" in
  y) "$BIN" service on || echo "You can still run it by hand with: bobs watch" ;;
  n) [ -z "$ON" ] || "$BIN" service off ;;
esac

echo
echo "bobs is installed. Open it with: bobs"
echo "Check that everything works:   bobs doctor"
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) echo; echo "~/.local/bin isn't on your PATH yet. Add this to your shell's startup file (such as ~/.bashrc):"
     echo '  export PATH="$HOME/.local/bin:$PATH"' ;;
esac
