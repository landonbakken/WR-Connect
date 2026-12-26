#!/bin/sh
# Downloads FFmpeg for building the client on Ubuntu, into third_party/ in the repo.
# Changes nothing else, needs no root rights, and does nothing if it is already there.
# SDL3 comes from Ubuntu instead: the package libsdl3-dev. On Windows use fetch-libraries.ps1.
#
# The SHA-256 is from checksums.sha256 of the same FFmpeg release.
# Always an "lgpl-shared" build, never a "gpl" one.
set -eu
url=https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/ffmpeg-n9.1-7-gb19b76de55-linux64-lgpl-shared-9.1.tar.xz
sha256=aa4a7da5ba80ffa819dd4eed785a40a5b3e28b513d72e48670208ec8f2afbbfc

third_party=$(cd "$(dirname "$0")/../.." && pwd)/third_party
folder=$third_party/ffmpeg
# Written last, so a half-finished folder never counts as done.
done=$folder/fetched-sha256.txt
if [ -f "$done" ] && [ "$(cat "$done")" = "$sha256" ]; then
    echo "ffmpeg is already there."
    exit 0
fi
mkdir -p "$third_party"
archive=$third_party/ffmpeg.tar.xz
echo "Downloading $url"
if ! curl --fail --location --silent --show-error --retry 3 --proto '=https' --proto-redir '=https' --output "$archive" "$url"; then
    echo "Could not download ffmpeg. Check the internet connection and try again." >&2
    exit 1
fi
if ! echo "$sha256  $archive" | sha256sum --check --status; then
    rm "$archive"
    echo "The download of ffmpeg is not the expected file, so it was deleted." >&2
    exit 1
fi
rm -rf "$folder"
mkdir "$folder"
# The programs and manuals are not needed.
tar -xJf "$archive" -C "$folder" --strip-components=1 --exclude='*/bin' --exclude='*/doc' --exclude='*/man'
rm "$archive"
echo "$sha256" > "$done"
echo "ffmpeg is ready in $folder"
