#!/usr/bin/env bash
# Baixa um build LGPL fixo do FFmpeg, verifica o SHA-256 e extrai somente o binário e a LICENSE.
#
# Uso: scripts/fetch-ffmpeg.sh <os> <arch> <out_dir>
#   os:   windows | linux | macos
#   arch: x64 | arm64
#
# Funciona em runners Linux/macOS e no Git Bash do Windows. Nunca commite os binários gerados.
#
# ATENÇÃO: os valores marcados com TODO ainda não foram verificados. Enquanto houver
# placeholders, o script recusa rodar (falha fechada) em vez de baixar algo não verificado.
set -euo pipefail

# --- Versão fixada -----------------------------------------------------------------------
# Build BtbN/FFmpeg-Builds (licença LGPL, sem --enable-gpl/--enable-nonfree).
# TODO: trocar pela tag autobuild datada exata (ex.: autobuild-AAAA-MM-DD-HH-MM) escolhida
#       a partir de https://github.com/BtbN/FFmpeg-Builds/releases e confirmar os nomes dos assets.
FFMPEG_TAG="TODO-pin-autobuild-tag"
FFMPEG_VERSION_LABEL="TODO-ffmpeg-version"   # ex.: 7.1.x (apenas informativo)
FFMPEG_RELEASE_BASE="https://github.com/BtbN/FFmpeg-Builds/releases/download/${FFMPEG_TAG}"

# Nome exato do asset por alvo e seu SHA-256 (ambos TODO até verificação).
FFMPEG_ASSET_WIN64="TODO-ffmpeg-win64-lgpl.zip"
FFMPEG_SHA256_WIN64="TODO-sha256-win64"
FFMPEG_ASSET_LINUX64="TODO-ffmpeg-linux64-lgpl.tar.xz"
FFMPEG_SHA256_LINUX64="TODO-sha256-linux64"
FFMPEG_ASSET_LINUXARM64="TODO-ffmpeg-linuxarm64-lgpl.tar.xz"
FFMPEG_SHA256_LINUXARM64="TODO-sha256-linuxarm64"

# macOS: não há build LGPL oficial pronto e verificado aqui. Para fixar, informe uma URL
# de build LGPL (ex.: compilado com --disable-gpl --disable-nonfree) e seu SHA-256.
# TODO: decidir a fonte (ou compilar do código-fonte FFmpeg em CI) e preencher abaixo.
FFMPEG_MACOS_URL="TODO-macos-lgpl-url"
FFMPEG_SHA256_MACOS="TODO-sha256-macos"

# Código-fonte exato da versão fixada (para a licença LGPL): preencher junto com a tag.
FFMPEG_SOURCE_URL="https://github.com/FFmpeg/FFmpeg/tree/TODO-ffmpeg-version-tag"

die() { echo "fetch-ffmpeg: $*" >&2; exit 1; }

[[ $# -eq 3 ]] || die "uso: $0 <windows|linux|macos> <x64|arm64> <out_dir>"
OS="$1"; ARCH="$2"; OUT_DIR="$3"

case "$OS:$ARCH" in
  windows:x64)  URL="${FFMPEG_RELEASE_BASE}/${FFMPEG_ASSET_WIN64}";     SHA="$FFMPEG_SHA256_WIN64";    BIN="ffmpeg.exe" ;;
  linux:x64)    URL="${FFMPEG_RELEASE_BASE}/${FFMPEG_ASSET_LINUX64}";   SHA="$FFMPEG_SHA256_LINUX64";  BIN="ffmpeg" ;;
  linux:arm64)  URL="${FFMPEG_RELEASE_BASE}/${FFMPEG_ASSET_LINUXARM64}"; SHA="$FFMPEG_SHA256_LINUXARM64"; BIN="ffmpeg" ;;
  macos:*)      URL="$FFMPEG_MACOS_URL"; SHA="$FFMPEG_SHA256_MACOS"; BIN="ffmpeg" ;;
  *) die "combinação não suportada: $OS/$ARCH" ;;
esac

[[ "$URL" != *TODO* ]] || die "URL para $OS/$ARCH ainda é TODO; fixe a versão no script antes de usar."
[[ "$SHA" != TODO* ]]  || die "SHA-256 para $OS/$ARCH ainda é TODO; verifique o asset e preencha."

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

ARCHIVE="$WORK/$(basename "$URL")"
echo "Baixando $URL"
curl --fail --location --silent --show-error --retry 3 -o "$ARCHIVE" "$URL"

# Verificação obrigatória do checksum antes de extrair.
if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "$ARCHIVE" | awk '{print $1}')"
else
  ACTUAL="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"
fi
if [[ "$ACTUAL" != "$SHA" ]]; then
  die "SHA-256 divergente para $(basename "$ARCHIVE"): esperado $SHA, obtido $ACTUAL"
fi
echo "SHA-256 verificado."

# Extrai em diretório próprio e vazio; só copiamos o binário e a LICENSE.
EXTRACT="$WORK/extract"
mkdir -p "$EXTRACT"
case "$ARCHIVE" in
  *.zip)
    if command -v unzip >/dev/null 2>&1; then unzip -q "$ARCHIVE" -d "$EXTRACT"; else tar -xf "$ARCHIVE" -C "$EXTRACT"; fi ;;
  *.tar.xz) tar -xJf "$ARCHIVE" -C "$EXTRACT" ;;
  *.tar.gz|*.tgz) tar -xzf "$ARCHIVE" -C "$EXTRACT" ;;
  *) die "formato de arquivo não suportado: $ARCHIVE" ;;
esac

FFBIN="$(find "$EXTRACT" -type f -path '*/bin/*' -name "$BIN" | head -n 1)"
[[ -n "$FFBIN" ]] || die "binário $BIN não encontrado no pacote"
LICENSE_FILE="$(find "$EXTRACT" -type f \( -iname 'LICENSE' -o -iname 'LICENSE.txt' -o -iname 'COPYING.LGPLv2.1' \) | head -n 1)"
[[ -n "$LICENSE_FILE" ]] || die "arquivo de licença não encontrado no pacote"

mkdir -p "$OUT_DIR"
cp "$FFBIN" "$OUT_DIR/$BIN"
chmod 755 "$OUT_DIR/$BIN" 2>/dev/null || true
cp "$LICENSE_FILE" "$OUT_DIR/FFMPEG-LICENSE"

echo "Pronto: $OUT_DIR/$BIN e $OUT_DIR/FFMPEG-LICENSE (FFmpeg ${FFMPEG_VERSION_LABEL}, fonte: ${FFMPEG_SOURCE_URL})"
