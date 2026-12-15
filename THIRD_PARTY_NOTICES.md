# Avisos de terceiros (Third-Party Notices)

## FFmpeg

O PrismCast Studio distribui, junto com o aplicativo, um executável do **FFmpeg** usado para
a transmissão ao vivo (RTMP/RTMPS) e para a gravação.

- **Licença:** GNU Lesser General Public License v2.1 ou posterior (LGPL-2.1+).
  O texto da licença acompanha o pacote como `FFMPEG-LICENSE`.
- **Build distribuído:** compilado sem `--enable-gpl` e sem `--enable-nonfree`
  (somente componentes LGPL).
- **Versão e código-fonte:** a versão exata e a URL do código-fonte correspondente ao binário
  distribuído são fixadas em `scripts/fetch-ffmpeg.sh` (variáveis `FFMPEG_TAG`,
  `FFMPEG_VERSION_LABEL` e `FFMPEG_SOURCE_URL`).
  TODO: preencher a tag fixada e a URL do código-fonte correspondente antes do primeiro release.
- **Modificações:** nenhuma. O binário é o build upstream, sem alterações.

### Como o FFmpeg é usado

O FFmpeg é um **programa separado**, executado pelo PrismCast como processo independente
(via linha de comando, com entrada e saída por pipes). Ele não é vinculado (linkado) ao código
do PrismCast, que é distribuído sob a licença Apache-2.0 (ver `LICENSE`). O usuário pode
substituir o binário empacotado por outro de sua escolha pela configuração de caminho do FFmpeg.

### Código-fonte

O código-fonte do FFmpeg correspondente ao binário distribuído está disponível em:
`https://ffmpeg.org/download.html` e na tag indicada em `scripts/fetch-ffmpeg.sh`.
Versão distribuída: FFmpeg 8.1.3 (`n8.1.3-1018-g945159fc5b`), código-fonte em
`https://github.com/FFmpeg/FFmpeg/tree/945159fc5b`.

No `.exe` portátil avulso do Windows o mesmo binário vai embutido no executável e é extraído,
sem modificação, para `%LOCALAPPDATA%\PrismCast\ffmpeg\` na primeira execução.

Builds usados: BtbN/FFmpeg-Builds (Windows e Linux, variante `lgpl`).
TODO: confirmar a fonte para macOS (ainda não definida).

## NDI®

O PrismCast Studio oferece saída e fonte de rede NDI. O SDK do NDI **não** é distribuído com o
aplicativo: o **NDI Runtime** é carregado em tempo de execução, quando instalado pelo usuário
(`https://ndi.video/tools/`).

NDI® is a registered trademark of Vizrt NDI AB.

## Geist e Geist Mono (fontes da interface)

O PrismCast Studio usa as fontes **Geist** e **Geist Mono** para o texto e os números da
interface. Os arquivos estão em `assets/fonts/` (`Geist-Regular`, `Geist-Medium`,
`Geist-SemiBold`, `GeistMono-Regular` e `GeistMono-Medium`).

- **Copyright:** 2024 The Geist Project Authors (https://github.com/vercel/geist-font.git)
- **Licença:** SIL Open Font License, versão 1.1. O texto completo acompanha o projeto em
  `assets/fonts/OFL.txt`.
