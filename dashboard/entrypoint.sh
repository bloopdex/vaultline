#!/bin/sh
# Render the server block from the three VAULTLINE_* variables (and only
# those: nginx's own $variables stay as written), then run nginx in the
# foreground. Everything is written to /tmp, so a read-only root works.
set -eu
envsubst '${VAULTLINE_DASHBOARD_LISTEN} ${VAULTLINE_DASHBOARD_HOSTS} ${VAULTLINE_API_URL}' \
    < /etc/vaultline-dashboard/default.conf.template > /tmp/default.conf
exec nginx -e /dev/stderr -g 'daemon off;'
