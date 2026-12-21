# PrismCast Studio v5.2.0 — Áudio, eficiência e opções avançadas (Windows & Linux)

### Áudio
- **Corrigido**: o ajuste de sincronia fazia o tom oscilar na gravação e na transmissão. Agora o tom fica estável.
- **Corrigido**: quando o PC engasgava, trechos de 10 ms de áudio se perdiam. O mixer agora tem uma thread própria e recupera o atraso.
- Diferenças de relógio entre microfone e placa de som são corrigidas aos poucos, sem estalos nem atraso acumulado.
- Limitador na mixagem principal, no monitor e em cada faixa: somar vários canais não estoura mais.
- Mudar volume ou balanço e silenciar um canal não causa mais cliques.

### Eficiência e memória
- Transmissão, gravação, NDI e câmera virtual usam o mesmo quadro na memória, em vez de uma cópia para cada saída.
- As filas de vídeo ficaram bem menores: antes podiam guardar centenas de MB em 1080p quando o encoder atrasava.
- Iniciar ou parar uma saída não derruba mais quadros e áudio das outras.
- A janela se redesenha menos quando está minimizada ou fora do Estúdio.

### Opções avançadas (Saída e gravação › Avançado)
- Novas: ajuste (tune), tamanho do buffer, análise antecipada (look-ahead), ajuste psicovisual, passagens por quadro (NVENC) e opções personalizadas do encoder. Só aparecem as que o seu encoder aceita.
- **Gravar ao transmitir**, com a opção de continuar gravando depois de encerrar a live. Vale também pelos atalhos e pelo Stream Deck.
- Prioridade do processo no Windows, em Ajustes › Geral.
- **Corrigido**: qualidade fixa (CQP) em AV1 na NVIDIA e na AMD gerava arquivos enormes. No Linux, o AV1 por VA-API ignorava o valor.
- **Corrigido**: no Linux, escolher VA-API à mão podia impedir a gravação.

### Interface
- **Sem transparências**: encerrar a live, fechar o app, filtros, propriedades avançadas de áudio, estatísticas, logs, relatório de falha, assistente e importação do OBS têm fundo sólido.
- Ajustes de Saída e gravação, NDI e Geral, e os filtros de áudio, reorganizados em linhas, com valores que podem ser arrastados ou digitados.
- As janelas abrem centralizadas, e o nome do canal aparece inteiro nas propriedades avançadas de áudio.

### Observações
- O Replay Buffer ainda não grava na interface nativa.
- Com o processador muito carregado, pausar a gravação ainda pode capturar cerca de 1 segundo da pausa.
