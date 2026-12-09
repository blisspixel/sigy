#!/bin/sh
# Pinned positive and negative CI-only decoder profiles. Neither is installed.
# Curl's default retry does not cover a DNS failure, so each download is
# attempted three times. A failed attempt removes its partial file. The
# checksum and the signature still run once.
set -eu
fetch() {
  url=$1
  output=$2
  seconds=$3
  attempt=1
  while [ "$attempt" -le 3 ]; do
    if curl --proto '=https' --tlsv1.2 --fail --silent --show-error --location \
      --max-time "$seconds" "$url" -o "$output"; then
      return 0
    else
      status=$?
    fi
    rm -f "$output"
    if [ "$attempt" -eq 3 ]; then
      return "$status"
    fi
    sleep $((attempt * 5))
    attempt=$((attempt + 1))
  done
  return 1
}
task_root=$(mktemp -d "${RUNNER_TEMP:-/tmp}/sigy-ffmpeg.XXXXXX")
cd "$task_root"
fetch https://ffmpeg.org/ffmpeg-devel.asc signing-key.asc 30
mkdir -m 700 keyring
gpg --batch --homedir "$task_root/keyring" --import signing-key.asc
build_decoder() (
version=$1
digest=$2
variable=$3
archive="ffmpeg-$version.tar.xz"
fetch "https://ffmpeg.org/releases/$archive" "$archive" 120
printf '%s  %s\n' "$digest" "$archive" | sha256sum --check
fetch "https://ffmpeg.org/releases/$archive.asc" "$archive.asc" 30
gpg --batch --homedir "$task_root/keyring" --status-fd 1 --verify "$archive.asc" "$archive" > "$archive.signature.status"
awk '$1 == "[GNUPG:]" && $2 == "VALIDSIG" && $3 == "FCF986EA15E6E293A5644F10B4322F04D67658D8" { valid=1 } END { exit !valid }' "$archive.signature.status"
tar -xJf "$archive"
cd "ffmpeg-$version"
# Configure calls this muxer pcm_s16le. The ffmpeg -f name stays s16le.
# A request for s16le matches nothing once null matches, so the muxer stays off
# and ASR transcoding fails before any sample is written.
./configure --disable-everything --disable-autodetect --disable-doc --disable-debug \
  --disable-x86asm --disable-network --disable-ffplay --disable-ffprobe \
  --enable-ffmpeg --enable-protocol=file,pipe --enable-demuxer=wav \
  --enable-decoder=pcm_u8,pcm_s16le --enable-encoder=pcm_s16le \
  --enable-muxer=null,pcm_s16le --enable-filter=anull,aresample,atrim,asetpts
make -j2
./ffmpeg -hide_banner -muxers | grep -q s16le
printf '%s=%s/ffmpeg\n' "$variable" "$PWD" >> "$GITHUB_ENV"
)

build_decoder 9.0.2 8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e SIGY_TEST_FFMPEG
# This deliberately incompatible clock fixture must not follow the runner's apt version.
build_decoder 6.1.1 8684f4b00f94b85461884c3719382f1261f0d9eb3d59640a1f4ac0873616f968 SIGY_TEST_LEGACY_FFMPEG
