#!/usr/bin/env bash
# Runs one command inside the Linux build image (plan E1). The host installs nothing.
#
#   scripts/docker-run.sh [--rebuild] [--audio] -- <command> [args...]
#
#   --rebuild  rebuild the image even if it exists
#   --audio    start a PulseAudio daemon with a null sink named rec_test (set as default) before the
#              command, so audio tests have a sound server
#
# Run rules: the container runs as the host user (--user), mounts only this worktree (read-write)
# and two named volumes (cargo registry, cargo target dir), is always --rm, and never gets
# --privileged, --cap-add, host networking, the docker socket, / , /etc or $HOME.
set -euo pipefail

IMAGE="bruha-recorder-build"
CARGO_VOLUME="bruha-recorder-cargo"
TARGET_VOLUME="bruha-recorder-target"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
rebuild=0
audio=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --rebuild) rebuild=1; shift ;;
    --audio) audio=1; shift ;;
    --) shift; break ;;
    *) echo "docker-run.sh: unknown option '$1' (use -- before the command)" >&2; exit 2 ;;
  esac
done

if [[ $# -eq 0 ]]; then
  echo "usage: scripts/docker-run.sh [--rebuild] [--audio] -- <command> [args...]" >&2
  exit 2
fi

uid="$(id -u)"
gid="$(id -g)"

if [[ "$rebuild" -eq 1 ]] || ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  echo "docker-run.sh: building $IMAGE (uid=$uid gid=$gid)" >&2
  docker build \
    --file "$root/docker/linux-build.Dockerfile" \
    --build-arg "UID=$uid" --build-arg "GID=$gid" \
    --tag "$IMAGE" \
    "$root/docker"
fi

audio_prelude='
# PulseAudio refuses a runtime dir it does not own, so make a private one.
XDG_RUNTIME_DIR="$(mktemp -d)"
export XDG_RUNTIME_DIR
pulseaudio --daemonize=yes --exit-idle-time=-1 --system=false
for _ in $(seq 1 20); do pactl info >/dev/null 2>&1 && break; sleep 0.5; done
pactl info >/dev/null 2>&1 || { echo "docker-run.sh: PulseAudio did not start" >&2; exit 1; }
pactl load-module module-null-sink sink_name=rec_test >/dev/null
pactl set-default-sink rec_test
exec "$@"
'

if [[ "$audio" -eq 1 ]]; then
  wrapper=(bash -c "$audio_prelude" docker-run-audio)
else
  wrapper=()
fi

exec docker run --rm \
  --user "$uid:$gid" \
  --volume "$root:/work" \
  --volume "$CARGO_VOLUME:/cargo" \
  --volume "$TARGET_VOLUME:/cargo-target" \
  --workdir /work \
  "$IMAGE" \
  ${wrapper[@]+"${wrapper[@]}"} "$@"
