# PrismCast Studio v5.0.0 — Redesign completo (Windows & Linux)

Uma versão nova por inteiro na aparência. A ideia que guia tudo: **a interface é luz branca; o espectro é o sinal.** O app ficou preto, branco e cinza, e as cores do prisma só aparecem quando algo está saindo — ao vivo, gravando, áudio passando.

### Nova identidade
- **Ícone novo**: o prisma em linha fina, com o feixe branco entrando e o espectro saindo, numa versão simplificada para a barra de tarefas.
- **Fontes Geist e Geist Mono**: números de FPS, dB e cronômetros alinhados.
- **Temas Escuro, Claro e Sistema** no lugar dos 10 temas e 9 cores de destaque. Quem usava um tema antigo é levado automaticamente para o mais próximo.
- Em **Ajustes → Aparência**: intensidade do espectro, linha de luz ao vivo, medidores coloridos, escala, densidade e **Reduzir movimento**.

### Estúdio
- **Barra superior em três zonas**: cena atual à esquerda, busca e comandos (`Ctrl+K`) no centro, Gravar e Transmitir à direita.
- **Trilho de ícones** fixo à esquerda e **palco maior**, com seleção em branco e etiqueta com o nome da fonte.
- **Doca Cenas | Fontes | Mixer**: as cenas mostram a tecla de atalho (1–9) e as fontes dizem de qual cena são.
- **Mixer vertical** estilo mesa de som: medidores estéreo, fader e dB em cada canal, e a Saída com escala e LUFS.
- **Inspetor** com campos X, Y, L e A no estilo do Figma e seções sem molduras.
- **Barra de status** discreta, em fonte mono, que só ganha cor quando algo sai do normal.

### Ao vivo
- **Pílula AO VIVO** com cronômetro, **linha de luz espectral** sob a barra superior e botão **Encerrar** com borda espectral.
- Contorno **NO AR** no palco e a saúde de cada destino (Mbps) acima dele.
- **Antes de transmitir**, uma checagem rápida mostra o que vai sair (destinos, microfone) e conta 3 segundos; `Esc` cancela. Dá para desligar com "Não perguntar de novo".
- **Encerrar pede confirmação**, com o tempo no ar e quantos destinos estão ativos.
- **Chat unificado** no painel direito, que também pode abrir **em janela própria** para outro monitor.
- **Avisos fixos** no palco para destino que caiu, bitrate reduzido pela rede e microfone sem sinal.

### Fontes, páginas e primeiro uso
- **Adicionar fonte** num só lugar: categorias à esquerda e miniaturas reais das telas e janelas.
- **Cena vazia** e **captura perdida** com instruções claras e o próximo passo.
- **Destinos, Rede local e Ajustes** em listas agrupadas; Ajustes ganhou coluna de categorias com busca. **Atalhos** mostram as teclas desenhadas.
- **Primeiro uso** em tela cheia, com a barra de progresso que acende o espectro a cada passo.

### Qualidade
- Testado de **960×600 a 4K**: nada se sobrepõe nem sai da janela, e em janelas baixas a doca vira abas.
- Interface continua 100% traduzida para o inglês.

### Observações
- Os atalhos globais de transmissão ainda iniciam a live direto, sem a checagem de 3 segundos.
- O envio de mensagens no chat unificado continua indo só para a Twitch.
- O FFmpeg do sistema continua sendo usado (ainda não vai junto no instalador).
