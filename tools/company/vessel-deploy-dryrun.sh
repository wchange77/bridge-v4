#!/usr/bin/env bash
# Verify templates and run the recovery rehearsal inside disposable namespaces.
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
bridge=
source=
args=()
while (($#)); do
  case "$1" in
    --bridge) bridge=$(realpath -e -- "${2:?--bridge needs a native binary}"); shift 2 ;;
    --source) source=$(realpath -e -- "${2:?--source needs a frozen SQLite snapshot}"); shift 2 ;;
    --lan-cidr|--root|--state|--git-root|--shared-root)
      args+=("$1" "${2:?option needs a value}"); shift 2 ;;
    -h|--help)
      printf '%s\n' 'vessel-deploy-dryrun.sh --bridge BINARY [--source FROZEN_DB] [--lan-cidr CIDR]' \
        '  [--root DIR] [--state DIR] [--git-root DIR] [--shared-root DIR]'
      exit 0 ;;
    *) printf 'Unknown option %s\n' "$1" >&2; exit 2 ;;
  esac
done
[[ -f "$bridge" && -x "$bridge" ]] || { echo "Supply --bridge with a native Linux binary" >&2; exit 2; }
binds=()
if [[ -n "$source" ]]; then
  [[ -f "$source" && ! -s "$source-wal" ]] || { echo "Supply a frozen SQLite database with no live WAL" >&2; exit 2; }
  binds+=(--ro-bind "$source" /opt/migrated-source.db)
  args+=(--source /opt/migrated-source.db)
fi

umask 077
scratch=$(mktemp -d -- "${TMPDIR:-/tmp}/vessel-deploy.XXXXXX")
trap 'rm -f -- "$scratch/passwd" "$scratch/group"; rmdir -- "$scratch/test/tmp" "$scratch/test" "$scratch" 2>/dev/null || true' EXIT
mkdir -p "$scratch/test/tmp"
cat > "$scratch/passwd" <<'FIXTURE'
root:x:0:0:root:/run:/bin/sh
bridge-vessel:x:0:0:fixture:/run:/bin/sh
sshd:x:65534:65534:fixture:/run:/usr/sbin/nologin
FIXTURE
printf '%s\n' 'root:x:0:' 'bridge-vessel:x:0:' 'nogroup:x:65534:' > "$scratch/group"

options=(
  --unshare-all --uid 0 --gid 0 --cap-add CAP_NET_ADMIN --new-session --die-with-parent
  --clearenv --ro-bind / / --proc /proc --dev /dev --tmpfs /run --dir /run/sshd
  --tmpfs /home --tmpfs /opt --tmpfs /srv --tmpfs /var/lib --bind "$scratch/test/tmp" /tmp
  --tmpfs /etc --tmpfs /root --tmpfs /media --tmpfs /mnt
  --ro-bind "$scratch/passwd" /etc/passwd --ro-bind "$scratch/group" /etc/group
  --ro-bind "$root" /opt/vessel-src --ro-bind "$bridge" /var/lib/bridge-vessel/bridge/bin/bridge
  "${binds[@]}" --chdir /opt/vessel-src
  --setenv VESSEL_DRYRUN_OUTER_NET "$(readlink /proc/self/ns/net)"
  --setenv TMPDIR /tmp
  --setenv PATH /usr/sbin:/usr/bin:/sbin:/bin --setenv LANG C.UTF-8 --setenv PYTHONDONTWRITEBYTECODE 1
)
bwrap "${options[@]}" python3 -S tools/company/test_vessel_deploy.py --bridge /var/lib/bridge-vessel/bridge/bin/bridge "${args[@]}"
