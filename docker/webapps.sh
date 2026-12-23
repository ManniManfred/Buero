#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Web-Anwendungen fürs Docker-Image holen (siehe Dockerfile, Stufe „webapps“):
# Tupfer Designer nach /tupfer, Craft-Editoren ($CRAFT_APPS) nach /craft/<app>, je mit VERSION.
set -eu
# Neuestes Release: $1 = Repository, $2 = Muster des Dateinamens → "version adresse sha256"
release() {
  curl -fsSL -H "Accept: application/vnd.github+json" "https://api.github.com/repos/$1/releases/latest" \
    | jq -r --arg re "$2" '.tag_name as $t | .assets[] | select(.name | test($re))
        | "\($t | ltrimstr("v")) \(.browser_download_url) \(.digest // "" | ltrimstr("sha256:"))"' | head -n 1
}
# $1 = Adresse, $2 = Ziel, $3 = SHA-256 (leer = ohne Prüfung)
fetch() {
  curl -fsSL -o "$2" "$1"
  if [ -n "${3:-}" ]; then echo "$3  $2" | sha256sum -c -; fi
}
# .gz-Fassungen (der Server liefert sie aus, statt jedes Mal zu komprimieren)
precompress() {
  find "$1" -type f \( -name '*.wasm' -o -name '*.js' -o -name '*.html' -o -name '*.css' \) -size +1k \
    -exec sh -c '[ -e "$1.gz" ] || gzip -k -6 "$1"' _ {} \;
}

# Tupfer Designer
if [ -n "$TUPFER_URL" ]; then
  fetch "$TUPFER_URL" /tmp/tupfer.tar.gz
  version=$(echo "$TUPFER_URL" | sed -n 's#.*/download/v\{0,1\}\([^/]*\)/.*#\1#p')
else
  set -- $(release ManniManfred/Tupfer '^Tupfer-Designer-Nextcloud\.tar\.gz$')
  fetch "$2" /tmp/tupfer.tar.gz "${3:-}"
  version=$1
fi
tar -xzf /tmp/tupfer.tar.gz -C /tmp
test -f /tmp/tupfer/editor/index.html
mv /tmp/tupfer/editor /tupfer
if [ -n "$version" ]; then echo "$version" > /tupfer/VERSION; fi
rm -rf /tmp/tupfer /tmp/tupfer.tar.gz

# Craft-Editoren
mkdir -p /craft
for app in $CRAFT_APPS; do
  set -- $(release "storytold/$app" "^$app-web-.*\\.zip$")
  fetch "$2" "/tmp/$app.zip" "${3:-}"
  unzip -q "/tmp/$app.zip" -d "/tmp/$app"
  index=$(find "/tmp/$app" -name index.html | awk '{ print length($0) " " $0 }' | sort -n | head -n 1 | cut -d' ' -f2-)
  mv "$(dirname "$index")" "/craft/$app"
  rm -f "/craft/$app/_headers" "/craft/$app/.htaccess"
  echo "$1" > "/craft/$app/VERSION"
  precompress "/craft/$app"
  rm -rf "/tmp/$app" "/tmp/$app.zip"
done
