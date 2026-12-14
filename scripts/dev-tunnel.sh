#!/bin/bash
set -euo pipefail

developer=${1:-$(id -un)}
if [[ ! "$developer" =~ ^[a-z][a-z0-9-]{0,31}$ ]]; then
    echo 'Use a lowercase VM login of up to 32 letters, digits or hyphens.' >&2
    exit 1
fi
host="$developer@shell.betaporter.dev"
socket="/run/youdo-tunnels/$developer/app.sock"

if ! curl --silent --fail --max-time 2 http://127.0.0.1:8180/ready >/dev/null; then
    echo 'Start the YouDo backend in tunnel mode on port 8180 before connecting.' >&2
    exit 1
fi

# OpenSSH can leave the socket behind after a disconnect. Remove it only if
# it no longer has a listener. A second Mac must not replace an active tunnel.
ssh -T "$host" python3 - "$socket" <<'PY'
import errno
import pathlib
import socket
import sys

path = pathlib.Path(sys.argv[1])
if not path.parent.is_dir():
    sys.exit("Your tunnel directory has not been provisioned on the VM.")
if path.is_symlink() or (path.exists() and not path.is_socket()):
    sys.exit("The tunnel path is not a Unix socket.")
with socket.socket(socket.AF_UNIX) as client:
    client.settimeout(2)
    try:
        client.connect(str(path))
    except FileNotFoundError:
        pass
    except OSError as error:
        if error.errno != errno.ECONNREFUSED:
            raise
        path.unlink(missing_ok=True)
    else:
        sys.exit("An SSH tunnel is already listening for this developer.")
PY

printf 'Connecting https://local.getyoudo.com/%s/ (Ctrl+C to stop)\n' "$developer"
exec ssh -NT -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -o ServerAliveCountMax=3 \
    -R "$socket:127.0.0.1:8180" "$host"
