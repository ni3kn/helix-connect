#!/bin/sh
set -e
# A fresh host key per container; `docker restart` keeps it.
if [ ! -f /etc/ssh/ssh_host_ed25519_key ]; then
  ssh-keygen -q -t ed25519 -N '' -f /etc/ssh/ssh_host_ed25519_key
fi
if [ "${FORWARDING:-yes}" = "no" ]; then
  sed -i 's/^AllowTcpForwarding yes/AllowTcpForwarding no/' /etc/ssh/sshd_config
fi
busybox-extras httpd -p 8000 -h /srv/www
exec /usr/sbin/sshd -D -e
