# PrismCast Studio v5.2.1 — Correção da transmissão e das gravações (Windows & Linux)

### Transmissão
- **Corrigido**: quando a placa recusava o encoder ou uma opção avançada, o app mostrava "ao vivo" sem enviar nada e reconectava para sempre. Agora o encoder é testado com os seus ajustes antes de entrar no ar. Se ele falha, o app usa outro que funciona e avisa.
- **Corrigido**: no modo FFmpeg direto, a conexão caía e voltava a cada poucos segundos (defeito da v5.2.0). Nesse modo, usado também em SRT, WHIP, RIST e HLS, o bitrate fica fixo.
- **Corrigido**: em HEVC e AV1, o vídeo parava de sair depois de um ajuste automático de bitrate.
- "Ao vivo" só aparece quando o vídeo está saindo. Se um destino cai, o motivo aparece na tela.
- Com vários destinos, o que cai volta sozinho, sem interromper os outros.
- Sem nenhum destino com chave, o app explica o que falta em vez de dizer que está ao vivo.
- Quando as tentativas de reconexão acabam, a interface sai do "ao vivo".

### Gravação
- **Corrigido**: MP4 e MOV saíam sem a duração, e o player não mostrava o tempo nem deixava avançar. Vale também para gravações divididas. Se o app fechar no meio, o arquivo ainda abre.
- Se o FFmpeg parar no meio da gravação, o app avisa na hora, e não só ao clicar em parar.

### Stream Deck
- Os avisos de transmissão e gravação são enviados só quando algo muda, e não a cada segundo.

### Observações
- Gravações feitas em versões anteriores continuam sem a duração. Para corrigir uma delas sem perder qualidade: `ffmpeg -i antigo.mp4 -c copy corrigido.mp4`.
- O Replay Buffer ainda não grava na interface nativa.
