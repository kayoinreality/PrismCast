#!/usr/bin/env bash
# Baixa um build LGPL fixo do FFmpeg, verifica o SHA-256 e extrai somente o binário e a LICENSE.
#
# Uso: scripts/fetch-ffmpeg.sh <os> <arch> <out_dir>
#   os:   windows | linux | macos
#   arch: x64 | arm64
#
# Funciona em runners Linux/macOS e no Git Bash do Windows. Nunca commite os binários gerados.
#
# Windows e Linux estão fixados e verificados. macOS ainda é TODO: o script recusa rodar
# (falha fechada) para esse alvo em vez de baixar algo não verificado.
set -euo pipefail

# --- Versão fixada -----------------------------------------------------------------------
# Build BtbN/FFmpeg-Builds (licença LGPL, sem --enable-gpl/--enable-nonfree).
# Tag de fim de mês (o BtbN mantém essas; as diárias são apagadas). Hashes tirados do
# checksums.sha256 da própria release. Para atualizar: escolha outra tag autobuild-AAAA-MM-último-dia,
# baixe checksums.sha256 dela e troque nomes + hashes abaixo.
FFMPEG_TAG="autobuild-2026-11-30-12-45"
FFMPEG_VERSION_LABEL="8.1.3 (n8.1.3-1018-g945159fc5b)"
FFMPEG_RELEASE_BASE="https://github.com/BtbN/FFmpeg-Builds/releases/download/${FFMPEG_TAG}"

# Nome exato do asset por alvo e seu SHA-256.
FFMPEG_ASSET_WIN64="ffmpeg-n8.1.3-1018-g945159fc5b-win64-lgpl-8.1.zip"
FFMPEG_SHA256_WIN64="a38f0e8a61686838186ac51e7b81afe3e23a5950b5e9346b38114689da8e02bc"
FFMPEG_ASSET_LINUX64="ffmpeg-n8.1.3-1018-g945159fc5b-linux64-lgpl-8.1.tar.xz"
FFMPEG_SHA256_LINUX64="254dbd9798cfd2248168239121a3385f06c6d41919051ebe11a5317c2ac2af5e"
FFMPEG_ASSET_LINUXARM64="ffmpeg-n8.1.3-1018-g945159fc5b-linuxarm64-lgpl-8.1.tar.xz"
FFMPEG_SHA256_LINUXARM64="7bb6b61d7b6883f65ad77a674872e2884cbac6de4537bea9d7c99c99642c207c"

# macOS: não há build LGPL oficial pronto e verificado aqui. Para fixar, informe uma URL
# de build LGPL (ex.: compilado com --disable-gpl --disable-nonfree) e seu SHA-256.
# TODO: decidir a fonte (ou compilar do código-fonte FFmpeg em CI) e preencher abaixo.
FFMPEG_MACOS_URL="TODO-macos-lgpl-url"
FFMPEG_SHA256_MACOS="TODO-sha256-macos"

# Código-fonte exato da versão fixada (para a licença LGPL): preencher junto com a tag.
FFMPEG_SOURCE_URL="https://github.com/FFmpeg/FFmpeg/tree/945159fc5b"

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
    # O Git Bash dos runners Windows não traz unzip, e o tar do MSYS não lê zip.
    if command -v unzip >/dev/null 2>&1; then
      unzip -q "$ARCHIVE" -d "$EXTRACT"
    elif command -v 7z >/dev/null 2>&1; then
      7z x -y -bd -o"$EXTRACT" "$ARCHIVE" >/dev/null
    elif command -v powershell.exe >/dev/null 2>&1; then
      WIN_ARCHIVE="$ARCHIVE"; WIN_EXTRACT="$EXTRACT"
      if command -v cygpath >/dev/null 2>&1; then
        WIN_ARCHIVE="$(cygpath -w "$ARCHIVE")"; WIN_EXTRACT="$(cygpath -w "$EXTRACT")"
      fi
      powershell.exe -NoProfile -NonInteractive -Command \
        "Expand-Archive -LiteralPath '$WIN_ARCHIVE' -DestinationPath '$WIN_EXTRACT' -Force"
    else
      die "nenhum extrator de zip disponível (instale unzip ou 7z)"
    fi ;;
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
