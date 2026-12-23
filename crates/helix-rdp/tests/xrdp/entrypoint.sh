#!/bin/sh
set -e
# A fresh self-signed certificate per container, so recreating the container changes it
# (the snakeoil certificate of the package install would otherwise be baked into the image).
if [ "${KEEP_IMAGE_CERT:-0}" != "1" ]; then
  make-ssl-cert generate-default-snakeoil --force-overwrite
fi
rm -f /var/run/xrdp/*.pid /var/run/xrdp-sesman.pid /var/run/xrdp.pid
mkdir -p /var/run/xrdp
/usr/sbin/xrdp-sesman
exec /usr/sbin/xrdp --nodaemon
