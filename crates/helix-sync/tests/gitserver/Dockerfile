# A Git server for the live sync tests: `git http-backend` behind nginx with HTTPS
# (self-signed for localhost/127.0.0.1) and basic auth (user `oauth2`, password = token).
# Build: docker build -t helix-git-test crates/helix-sync/tests/gitserver
FROM alpine:3.20
RUN apk add --no-cache git git-daemon nginx fcgiwrap spawn-fcgi openssl apache2-utils
RUN mkdir -p /etc/helix /srv/git \
 && openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=localhost" \
      -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
      -keyout /etc/helix/key.pem -out /etc/helix/cert.pem \
 && htpasswd -bc /etc/helix/htpasswd oauth2 helix-test-token \
 && git config --system safe.directory '*' \
 && git config --system http.receivepack true
COPY nginx.conf /etc/nginx/nginx.conf
COPY start.sh new-repo.sh /usr/local/bin/
RUN chmod +x /usr/local/bin/start.sh /usr/local/bin/new-repo.sh && new-repo.sh vault
EXPOSE 443
CMD ["/usr/local/bin/start.sh"]
