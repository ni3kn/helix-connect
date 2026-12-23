# The live-test SSH server of helix-ssh's port forwards: OpenSSH on Alpine with TCP
# forwarding on and GatewayPorts clientspecified, plus a small HTTP server on port 8000
# (body: "helix-forward-ok") and curl for remote-forward checks via `docker exec`.
# Build: docker build -t helix-openssh-test crates/helix-ssh/tests/openssh
# Run:   docker run -d --name helix-openssh -p 127.0.0.1:2222:22 helix-openssh-test
# Login: helix / helix-ssh-pw
FROM alpine:3.20

RUN apk add --no-cache openssh-server busybox-extras curl \
 && adduser -D -s /bin/sh helix \
 && echo 'helix:helix-ssh-pw' | chpasswd \
 && mkdir -p /srv/www \
 && printf 'helix-forward-ok' > /srv/www/index.html

COPY sshd_config /etc/ssh/sshd_config
COPY entrypoint.sh /entrypoint.sh
RUN chmod 755 /entrypoint.sh
EXPOSE 22
ENTRYPOINT ["/entrypoint.sh"]
