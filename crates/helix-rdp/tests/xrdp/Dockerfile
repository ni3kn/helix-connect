# The live-test RDP server of helix-rdp: xrdp + xorgxrdp on Debian trixie (xrdp 0.10.1:
# bookworm's 0.9.21 resizes X but never reactivates the RDP desktop), one xterm, no
# window manager. TLS only: xrdp has no NLA.
# Build: docker build -t helix-xrdp-test crates/helix-rdp/tests/xrdp
# Run:   docker run -d --name helix-xrdp -p 127.0.0.1:33890:3389 helix-xrdp-test
# Login: helix / helix-rdp-pw
FROM debian:trixie-slim

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends xrdp xorgxrdp xterm xauth xclip dbus-x11 procps ssl-cert openssl \
 && rm -rf /var/lib/apt/lists/*

RUN useradd -m -s /bin/bash helix && echo 'helix:helix-rdp-pw' | chpasswd

# The session is just xterm: when it exits (or is killed), the X session ends and xrdp
# logs the user out.
RUN printf '#!/bin/sh\nexec xterm -geometry 100x30+0+0\n' > /etc/xrdp/startwm.sh && chmod 755 /etc/xrdp/startwm.sh

COPY entrypoint.sh /entrypoint.sh
RUN chmod 755 /entrypoint.sh
EXPOSE 3389
ENTRYPOINT ["/entrypoint.sh"]
