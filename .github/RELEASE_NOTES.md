# PrismCast Studio v5.1.1 — Gravação e transmissão corrigidas (Windows & Linux)

### Gravação
- **Corrigido**: a gravação falhava com `Unknown encoder 'libx264'` e o aviso "FFmpeg não encontrado". O FFmpeg incluso não tem o `libx264`; agora o app usa o encoder da placa de vídeo (Intel QSV, NVIDIA NVENC, AMD AMF) ou o OpenH264 quando não há placa compatível.
- **Corrigido**: gravações em MP4 saíam praticamente sem áudio.
- **Corrigido**: gravações em WebM saíam cortadas e demoravam para parar.
- Se você escolher um codec que o seu PC não grava (por exemplo AV1 numa Intel UHD), as configurações mostram um aviso.
- "Salvar replay" não cria mais um arquivo vazio quando o Replay Buffer não tem vídeo.

### Transmissão
- **Corrigido**: o app fechava sozinho de 10 a 15 segundos depois de começar a transmitir.
- **Corrigido**: em PCs que não conseguem compor no fps configurado, a transmissão saía acelerada e travava no player (2 minutos viravam 33 segundos). Agora segue o relógio.
- **Corrigido**: o formato 9:16 saía achatado em 1920×1080; agora sai em 1080×1920.
- O bitrate automático só baixa quando a conexão está congestionada. Tela parada ou encoder lento não derrubam mais a qualidade até o mínimo.

### Interface
- Desfazer e `Ctrl+Z` voltam a funcionar depois de mover, redimensionar ou girar uma fonte.
- A seleção e o nome da fonte não cobrem mais a barra do palco.
- O inspetor mostra o tamanho do canvas que você está editando (1080×1920 no 9:16).
- Os controles deslizantes mostram o valor, e o botão "Encerrar" fica dentro da janela de confirmação.

### Observações
- O Replay Buffer ainda não grava na interface nativa.
- Com o processador muito carregado, pausar a gravação ainda pode capturar cerca de 1 segundo da pausa.
