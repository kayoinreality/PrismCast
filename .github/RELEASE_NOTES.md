# PrismCast Studio v4.0.0 — Paridade com o OBS, com UX própria (Windows & Linux)

A maior versão do PrismCast até aqui: todo ajuste que o OBS oferece, mais o que só o PrismCast tem (saída dupla 16:9 + 9:16, multistream e multichat nativos), com acabamento e UX pensados para quem está ao vivo.

### Correções do relato de usuários
- **Gravação que não abria:** no app nativo nenhum quadro chegava ao gravador. O novo gravador grava direto em **MP4/MOV (fragmentado, resiste a queda), MKV ou WebM**.
- **Login da Twitch** voltou a funcionar e **Ctrl+V** cola em todos os campos (chave de transmissão inclusive).
- **Pasta de gravação, resolução e FPS** agora ficam em Ajustes → Saída & Gravação e Vídeo.

### Saída e codificação
- Encoders **x264, x265, SVT-AV1, NVENC, QSV, AMF, VAAPI e VideoToolbox**; **H.264, HEVC e AV1**; **CBR, VBR e CQP**, preset, perfil, keyframe e B-frames, com detecção do que existe no seu PC.
- Gravação com encoder próprio, **divisão por tempo/tamanho**, **pausa**, padrão de nome e **até 6 faixas de áudio**.
- Destinos **SRT, RIST, WHIP e HLS**, **reconexão automática** e **atraso de transmissão**.

### Vídeo, fontes e filtros
- Resolução base e de saída, filtro de redimensionamento, **FPS fracionário (29,97/59,94)**, Rec.601/709 e HDR na saída (Rec.2100, 10 bits).
- Novas fontes: **arquivo de mídia** (loop, playlist), **slideshow**, **texto** (agora desenhado de verdade, com contorno e sombra), **cena como fonte** e **grupos**.
- **Rotação, espelhamento e 7 modos de mesclagem**; alinhamento, ajustar/esticar à tela.
- **8 filtros por fonte**: chroma key, color key, correção de cor, LUT (.cube/PNG), máscara, nitidez, rolagem e atraso.
- **Projetores** (programa, prévia, vertical, qualquer cena), **Multiview** com miniaturas e janela de **Estatísticas**.

### Áudio
- **Balanço, mono e sincronia de −950 ms a +20 s** por canal; medidores com **pico verdadeiro**; janela de **propriedades avançadas**.
- **44,1/48 kHz** e layouts de **mono a 7.1** na gravação.

### Fluxo de trabalho
- **Atalhos para qualquer ação**, inclusive com a janela minimizada, e **push-to-talk/push-to-mute**.
- **Perfis e coleções de cenas**; **importar do OBS** em um assistente; **assistente de configuração** com teste de banda.
- **Desfazer/refazer** (Ctrl+Z / Ctrl+Shift+Z), **painéis reorganizáveis**, **Modo Ao Vivo**, erros em linguagem simples e logs sem segredos.

### Ecossistema
- **Plugins WASM** isolados e com permissões (`docs/plugins.md`), **scripts de automação em Rhai** (`docs/scripts.md`) e **NDI** de entrada e saída (requer o NDI Runtime instalado).

### Observações
- O FFmpeg do sistema continua sendo usado (ainda não vai junto no instalador).
- As chaves de transmissão foram migradas automaticamente para o perfil "Padrão".
- Recursos que dependem de hardware ou serviços externos (encoders de GPU, NDI, RIST, WHIP) foram testados só por unidade; relate qualquer problema.
