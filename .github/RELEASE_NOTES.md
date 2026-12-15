# PrismCast Studio v5.1.0 — FFmpeg incluso e Destinos que conectam (Windows & Linux)

### FFmpeg já vem junto
- Não é mais preciso baixar o FFmpeg por fora. O **instalador**, o **zip portátil**, o **.tar.gz** e o **.deb** trazem o FFmpeg 8.1 (build LGPL, verificado por SHA-256).
- O **.exe portátil avulso** leva o FFmpeg dentro dele e o extrai na primeira vez que abre, em `%LOCALAPPDATA%\PrismCast\ffmpeg`.
- Quem configurou um caminho próprio de FFmpeg continua usando o seu.

### Destinos
- **Twitch**: "Conectar" agora mostra o código na tela e abre `twitch.tv/activate` no navegador, com Cancelar e Tentar de novo.
- **YouTube, Kick e TikTok**: "Conectar" abre a página da plataforma onde fica a chave de transmissão, com o campo pronto para colar.
- **Destinos RTMP personalizados podem ser removidos** (com confirmação; a chave salva também é apagada). Os destinos padrão ganharam **Desconectar**.
- **Corrigido**: a chave colada em "Salvar no cofre" não era gravada ("Destino não encontrado").

### Visual
- Paleta de comandos (`Ctrl+K`), menus e popups agora têm **fundo fosco e opaco**: o palco não aparece mais atrás do texto.

### Observações
- Os instaladores ficaram cerca de 100 MB maiores por causa do FFmpeg.
- Os atalhos globais de transmissão ainda iniciam a live direto, sem a checagem de 3 segundos.
- O envio de mensagens no chat unificado continua indo só para a Twitch.
