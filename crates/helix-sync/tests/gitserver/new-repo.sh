#!/bin/sh
# Creates an empty bare repository /srv/git/<name>.git that the server may push to.
set -e
git init --quiet --bare -b main "/srv/git/$1.git"
chown -R nginx:nginx "/srv/git/$1.git"
