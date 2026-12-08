#!/bin/sh
# Only these read-only inputs cross into the disposable operator environment.
set -eu
: "${SLURM_JOB_ID:?run in a Slurm allocation}"
binary=$(realpath -- "$1")
harness=$(realpath -- "$(dirname -- "$0")/latency.py")
runtime="/run/user/$(id -u)"
exec bwrap --unshare-net --unshare-pid --die-with-parent \
  --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
  --ro-bind /etc/passwd /etc/passwd --ro-bind /etc/group /etc/group \
  --ro-bind /etc/ld.so.cache /etc/ld.so.cache --dev /dev --proc /proc --tmpfs /tmp \
  --perms 0700 --tmpfs /home/probe --perms 0700 --tmpfs "$runtime" \
  --ro-bind "$binary" "$binary" --symlink "$binary" /binprobe/codex \
  --ro-bind "$harness" /latency.py --chdir /home/probe --clearenv \
  --setenv HOME /home/probe --setenv PATH /binprobe:/usr/bin:/bin \
  --setenv TERM xterm-256color --setenv LANG C.UTF-8 --setenv TZ UTC \
  --setenv SHELL /bin/bash --setenv XDG_RUNTIME_DIR "$runtime" \
  --setenv MOCK_API_KEY mock --setenv PROBE_TURNS "${PROBE_TURNS:-160}" \
  --setenv PROBE_STORAGE "${PROBE_STORAGE:-paginated}" \
  --setenv PROBE_OWNERSHIP "${PROBE_OWNERSHIP:-scoped}" \
  --setenv TOKIO_WORKER_THREADS 2 -- /usr/bin/python3 /latency.py
