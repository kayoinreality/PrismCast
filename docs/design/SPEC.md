# PrismCast v5 — Especificação de implementação do redesign

Referência visual **obrigatória**: `docs/design/redesign.html` (abra no navegador ou leia o CSS).
Todo valor de cor, raio, espaçamento e texto abaixo vem dela. Quando esta especificação e o HTML
divergirem, vale o HTML. Não invente elementos que não estejam lá.

Regra de ouro: **a interface é luz branca; o espectro é o sinal.** Neutros em quase tudo. Cor só
para estado: ao vivo/gravando (vermelho), nível de áudio (verde→amarelo→laranja→vermelho),
conectado (verde), atenção (amarelo), e o espectro completo apenas na linha de luz ao vivo, na
borda do botão Encerrar, no logotipo e em barras de progresso.

---

## 1. Tokens

### 1.1 Neutros (tema Escuro — padrão)

| Token | Valor | Uso |
|---|---|---|
| `BLACK` | `#000000` | fundo da janela, palco, trilho, barras |
| `INK_1` | `#0A0A0B` | painéis/cards, grupos de lista, campo de busca |
| `INK_2` | `#121214` | hover, campos numéricos, trilho de medidor |
| `INK_3` | `#1A1A1D` | item ativo de lista/nav, campos |
| `INK_4` | `#26262A` | segmento ativo, trilho de slider/toggle desligado |
| `LINE` | branco 7,5% (`rgba(255,255,255,0.075)`) | toda borda/hairline 1 px |
| `LINE_2` | branco 13% | borda de botão secundário, borda de popup, seleção de linha |
| `FG` | `#F5F5F7` | texto principal, botão primário (fundo), alças de seleção |
| `FG_2` | `#A1A1A6` | texto secundário |
| `FG_3` | `#6E6E73` | rótulos, ícones inativos, telemetria |
| `FG_4` | `#45454A` | desabilitado, itens ocultos, dicas de atalho |

### 1.2 Espectro (constantes, iguais nos dois temas)

`SPEC_RED #E5443B` · `SPEC_ORANGE #F08A24` · `SPEC_YELLOW #F5CF3A` · `SPEC_GREEN #39B86A` ·
`SPEC_BLUE #2E8BDB` · `SPEC_VIOLET #7A4FD0`.

- Ao vivo / gravando / tally / clip / destrutivo = `SPEC_RED`.
- Atenção = `SPEC_YELLOW`. OK/conectado = `SPEC_GREEN`. Informação/link = `SPEC_BLUE`.
- Medidor de áudio: gradiente por nível — 0–62% `SPEC_GREEN`, 80% `SPEC_YELLOW`, 90% `SPEC_ORANGE`, 100% `SPEC_RED`.
- Gradiente espectral completo = as 6 cores, em ordem, da esquerda para a direita.
- Cores de plataforma (Twitch, YouTube, Kick, TikTok) só aparecem como **ponto de 9 px** ou selo de letra de 16 px.

### 1.3 Tema Claro (secundário)

Inversão simples: `BLACK→#FFFFFF`, `INK_1→#F5F5F7`, `INK_2→#EDEDF0`, `INK_3→#E4E4E8`,
`INK_4→#D4D4D9`, `LINE→preto 8%`, `LINE_2→preto 14%`, `FG→#0A0A0B`, `FG_2→#4A4A50`,
`FG_3→#7A7A80`, `FG_4→#B0B0B6`. Botão primário = fundo `#0A0A0B`, texto branco. Espectro igual.

### 1.4 Forma

- Raio: controles (botão, campo, segmentado, linha de lista) **8 px**; cards/grupos **12 px**;
  popups, menus, modais, toasts **16 px** (menu de contexto 12 px); chips/pílulas = totalmente arredondados.
- Bordas: sempre 1 px `LINE` (ou `LINE_2` onde indicado). Sem bordas especulares, sem brilho, sem gradiente em superfícies sólidas.
- Sombra: **apenas** em camadas flutuantes (popups, menus, modais, toasts): `0 30 80 rgba(0,0,0,.7)`.
- Camadas flutuantes (popups, menus, modais, janelas, toasts) são **sólidas**, com tinta quase preta `rgb(14,14,16)`. Nada do palco aparece atrás do texto: sem transparência e sem desfoque.
- Fundo do estúdio: **preto liso**. Sem auroras, sem gradientes de fundo, sem “luz do fundo”.

### 1.5 Tipografia

- Interface: **Geist** (`assets/fonts/Geist-{Regular,Medium,SemiBold}.ttf`).
- Números/telemetria/dB/cronômetros/atalhos: **Geist Mono** (`assets/fonts/GeistMono-{Regular,Medium}.ttf`).
- Escala: título de página 26/600 (letter-spacing −0.03em); título de item 14/600; corpo 13/400;
  rótulo 11.5/500 em `FG_3`; telemetria mono 11–11.5.
- **Sem caixa-alta** em cabeçalhos de seção/dock (“Cenas”, não “CENAS”). Rótulos em `FG_3`, 11.5 px, peso 500.

### 1.6 Espaçamento

Grade de 4 px. Linhas de lista 32 px (28 px em janelas `Compact/Short`). Barra superior 44 px.
Barra de status 26 px. Trilho lateral 52 px de largura, itens 36×36 com raio 10.

---

## 2. Componentes

- **Botão primário**: fundo `FG`, texto preto, 600. Só **um** por tela (no estúdio: “Transmitir”).
- **Botão secundário**: fundo transparente, borda `LINE_2`, texto `FG`; hover fundo `INK_2`.
- **Botão fantasma**: sem borda, texto `FG_2`; hover texto `FG`.
- **Botão destrutivo**: texto `SPEC_RED`, borda vermelho 35%, fundo vermelho 12% (em diálogos).
- **Botão “Encerrar” ao vivo**: fundo preto, texto `FG`, borda de 1 px com o gradiente espectral
  animado (desliza horizontalmente, ciclo 4 s; parado se “Reduzir movimento”).
- **Gravar**: botão secundário com um círculo vazado de 9 px antes do texto; gravando → círculo cheio vermelho + cronômetro mono.
- **Campo numérico com rótulo interno** (estilo Figma): altura 28, fundo `INK_2`, sem borda (hover: `LINE_2`),
  rótulo curto em `FG_3` à esquerda (X, Y, L, A, ↑ ↓ ← →) e valor em mono.
- **Segmentado**: fundo `INK_1`, borda `LINE`, padding 2; segmento ativo fundo `INK_4`, texto `FG`; inativo texto `FG_3`.
- **Toggle**: 30×18; desligado trilho `INK_4` + bola `FG_2`; ligado trilho `FG` + bola preta.
- **Slider**: trilho 3 px `INK_4`, preenchimento `FG`, botão branco 14 px com sombra leve.
- **Linha de lista**: altura 32, raio 8. Hover fundo `INK_1`. Ativa (cena atual / nav ativo) fundo `INK_3`.
  Selecionada (fonte selecionada) fundo `INK_2` + contorno interno 1 px `LINE_2`. Oculta: texto e ícone `FG_4`.
  **Não** usar barra/marcador colorido à esquerda.
- **Kbd (tecla)**: mono 10.5, texto `FG_2`, borda `LINE_2` com base 2 px, raio 5, fundo `INK_1`.
- **Chip**: altura 24, pílula, borda `LINE_2`, texto `FG_2` 11.5; chip “adicionar” com borda tracejada.
- **Saúde (health chip)**: pílula borda `LINE`, ponto 6 px verde (ou amarelo se instável) + nome + valor mono.
- **Medidor horizontal**: 6 px, trilho `INK_2`, gradiente do §1.2 por nível, pico = traço branco 2 px.
- **Ícones**: traço 1.5, sem preenchimento, 16 px (14 em linhas densas, 18 no trilho). Cor `FG_3`; ativo `FG`.

---

## 3. Estrutura e telas

### 3.1 Barra superior (44 px, fundo preto, hairline embaixo) — três zonas

- **Esquerda**: marca do prisma 18 px · separador vertical · seletor de cena (ícone camadas + nome da cena + chevron; abre a lista de cenas). Em páginas que não são o estúdio, o seletor vira o título da página em `FG_2`.
- **Centro**: campo de busca de 340 px (altura 28, fundo `INK_1`, borda `LINE`, raio 8) com ícone de lupa, texto “Buscar ou executar um comando” em `FG_3` e kbd “Ctrl K” à direita. Clicar abre a paleta de comandos existente. Em larguras < 1280 vira só um botão-ícone de lupa.
- **Direita**: estado (ponto 7 px `FG_4` + “Fora do ar” em `FG_3`) · botão **Gravar** · botão primário **Transmitir** · (o menu “☰” atual continua existindo mas como botão-ícone “mais” discreto ao lado do estado).
- **Ao vivo**: no centro, no lugar da busca, aparece a **pílula ao vivo**: altura 28, pílula, fundo `INK_1`, borda `LINE_2`: ponto vermelho 8 px pulsando (anel que expande e some, 1,8 s) · “AO VIVO” 11 px 600 com tracking · cronômetro mono · “·” · “N assistindo” em `FG_3` (se houver contagem). À direita: ponto vermelho + cronômetro de gravação (se gravando) · botão **Encerrar** (§2).
- **Linha de luz**: quando ao vivo, uma faixa de **2 px** com o gradiente espectral ocupa toda a largura na base da barra superior, deslizando devagar (ciclo 6 s). Controlada por `Aparência › Linha de luz ao vivo` e desligada por “Reduzir movimento” (fica estática).

### 3.2 Trilho lateral (52 px)

Sempre trilho de ícones (sem a barra lateral expandida com textos). Itens 36×36, raio 10: Estúdio,
Destinos, Widgets, Rede local; espaço flexível; Ajustes; avatar circular 26 px com a inicial. Ativo:
fundo `INK_3` + ícone `FG`. Ao vivo, o item Destinos mostra um ponto vermelho 6 px no canto. Tooltip com o nome.

### 3.3 Estúdio

- Palco centralizado em fundo preto puro; o canvas tem raio 4 e contorno 1 px `LINE_2`. Barra do palco (40 px, hairline embaixo): segmentado **16:9 | 9:16 | Ambos** à esquerda (ícones paisagem/retrato/ambos) e “Ajustar à janela ▾” em `FG_3` à direita. Ao vivo, à direita aparecem os **chips de saúde** por destino com Mbps.
- **Seleção** no palco: contorno 1 px **branco**, alças quadradas brancas 7 px com borda preta 1 px, etiqueta com o nome da fonte colada em cima-esquerda (fundo branco, texto preto 10 px 600, raio 4). Nada de teal.
- **Ao vivo**: o contorno do canvas vira vermelho (`SPEC_RED` 55%) e, acima do canvas, rótulo “NO AR” (vermelho 10 px 600) + nome da saída + resolução mono em `FG_3`.
- Dica de atalhos abaixo do palco em `FG_4` com kbd: “Shift proporção livre · Alt recortar · Tab só o palco”.
- **Doca inferior** (já existe: Cenas | Fontes | Mixer): fundo preto, colunas separadas por hairline, sem cards. Cabeçalhos em caixa normal, `FG_3` 11.5/500, com ações “+” e “⋯” à direita (ícones 22 px).
  - **Cenas**: linhas 30–32 px com miniatura 30×17 (raio 3, borda `LINE_2`), nome, número mono `FG_4` à direita (tecla 1–9). Cena atual = fundo `INK_3`. Ao vivo, a cena no ar mostra ponto vermelho 6 px no lugar do número. Rodapé: ícone transição + “Transição” + valor “Esmaecer 300 ms” (mono) — clicar abre os controles atuais.
  - **Fontes**: título “Fontes · {nome da cena}”. Ícone do tipo + nome. Olho/cadeado só no hover ou na selecionada.
  - **Mixer vertical**: canais em colunas de 94 px separadas por hairline. Cada canal: nome (11 px, 500, ícone à esquerda, reticências) · corpo com **dois medidores verticais** de 4 px (L/R; trilho `INK_2`, preenchimento de baixo para cima com o gradiente do §1.2, pico branco) + **fader vertical** (trilho 2 px `INK_4`, botão branco 20×9 raio 3 com risco central preto) · valor em dB mono · linha de ícones (mudo, filtros/ajustes). Canal mudo: medidor `INK_4`, nome e valor `FG_4`, botão mudo vermelho com fundo vermelho 12%. Canal **Saída** fica à direita (largura 96, fundo `INK_1`), com escala mono (0, −12, −24, −48) e LUFS abaixo do dB. Se não couber, rolagem horizontal.
- **Inspetor (direita)** — aparece quando há fonte selecionada. Cabeçalho: ícone em quadrado 30 px `INK_3` + nome 14/600 + subtítulo `FG_3`; segmentado de largura total “Ajustes | Filtros | Chat”. Seções sem moldura separadas por hairline, títulos `FG_3` 11.5. Posição e tamanho: 2×2 campos com rótulo interno (X, Y, L, A). Recorte: 4 campos (↑ ↓ ← →). Aparência: Opacidade (slider), Cantos arredondados (slider), Espelhar (toggle), Mesclagem (select). Filtros ativos como chips + chip “+ Filtro”. Sem fonte selecionada e fora do ar: estado vazio discreto “Selecione uma fonte no palco ou na lista”. Sem seleção e **ao vivo**: mostrar a aba **Chat** automaticamente.
- **Chat** (aba do painel direito): chips de filtro “Todos · Twitch · YouTube · TikTok”; mensagens com selo de letra 16 px colorido pela plataforma, nome 600 `FG`, texto `FG_2`; eventos (inscrição etc.) com fundo `INK_2` raio 8. Caixa de resposta no rodapé: raio 12, borda `LINE_2`, fundo `INK_1`, placeholder “Responder em todos os chats…”, chip de destino e botão enviar 26 px branco com seta. Botão-ícone “Abrir em janela própria” ao lado das abas.

### 3.4 Barra de status (26 px)

Tudo em Geist Mono 11, `FG_3`, valores em `FG_2`: ponto de saúde 6 px (verde; amarelo se perdendo quadros; vermelho se falha) · “60 fps” · “render 4.2 ms” · “perdidos 0” · “encoder x264” · “GPU DirectX 12 · zero-copy”; à direita “câmera virtual ligada” (se ligada) e a versão. Sem selos coloridos (remover o “ZERO-COPY” verde).

### 3.5 Páginas (Destinos, Widgets, Rede local, Ajustes)

- Coluna central de 680 px (Widgets 900) com padding 40/40. Título 26/600 + subtítulo `FG_3` 13; ação secundária à direita do título.
- **Listas agrupadas** (estilo Ajustes do macOS): rótulo do grupo `FG_3` 11.5 acima; grupo com fundo `INK_1`, borda `LINE`, raio 12; linhas min 52 px separadas por hairline; texto à esquerda (título 13.5/500 + descrição `FG_3` 12), controle à direita.
- **Destinos**: grupo “Plataformas” (selo 32 px `INK_3` com letra + ponto de cor da plataforma 9 px no canto; nome; conta/estado; segmentado 16:9|9:16; toggle — não conectado: botão “Conectar”) e grupo “Qualidade” (Encoder, Bitrate, Bitrate adaptativo, Testar conexão).
- **Widgets**: barra de pasta do kit (ícone pasta + “Pasta do kit” + caminho mono + botão “Trocar”), filtro segmentado, grade de 3 colunas de cards (prévia 16:9 preta + nome + descrição). Hover mostra “Adicionar à cena” (primário pequeno) sobre a prévia.
- **Rede local**: 2 cards lado a lado (“Este computador” com toggle e **código de pareamento** mono 34 px; “Recebendo agora”) + grupo “Aparelhos encontrados” com latência mono e botão Conectar/Desconectar.
- **Ajustes**: segunda coluna de 224 px (borda direita hairline) com busca “Buscar ajuste” e as categorias com ícone (Geral, Aparência, Vídeo, Áudio, Saída e gravação, Atalhos | separador | Plugins, Scripts, NDI e câmera virtual, Stream Deck, Sobre — mapeie para as seções que existem hoje); conteúdo à direita na coluna de 680 px com listas agrupadas.
  - **Aparência**: grupo “Tema” com 3 cartões (Escuro, Claro, Sistema) com miniatura; grupo “Espectro” (Intensidade: Desligado | Sutil | Pleno; Linha de luz ao vivo; Medidores espectrais); grupo “Interface” (Escala slider 90–125%; Densidade: Confortável | Compacta; Reduzir movimento). **Remover** a galeria de 10 temas, as 9 cores de destaque, densidade do vidro, arredondamento e luz do fundo.
  - **Vídeo**: grupos “Horizontal · 16:9” (Resolução base, Resolução de saída, Quadros por segundo 30|60|Outro), “Vertical · 9:16” (Saída vertical, Resolução, Enquadramento inicial) e “Avançado”. Botão “Configurar automaticamente” ao lado do título.
  - **Atalhos**: busca; grupos por categoria; cada linha = nome da ação (+ dica `FG_3`) · teclas como kbd · “×” para limpar. Gravando: pílula com borda `FG`, ponto vermelho pulsando e “Pressione as teclas…”. Sem atalho: “Sem atalho” em `FG_4`.
  - Demais seções: mesma linguagem (listas agrupadas), sem mudar funcionalidade.

### 3.6 Camada flutuante

Superfície sólida quase preta, borda `LINE_2`, raio 16, sombra longa. Abrir: escala 98→100% + opacidade em 160 ms; fechar 100 ms.

- **Paleta Ctrl+K**: largura 640, campo 56 px com lupa e “Esc” à direita, resultados agrupados (Ações, Cenas, Fontes, Ajustes) com rótulo `FG_3` 11, linhas 38 px raio 9, ativa `INK_3`, trecho buscado em `FG` 600, atalho em kbd à direita; rodapé com “↑↓ navegar · ↵ executar · Tab mais opções”.
- **Adicionar fonte**: modal 820×500 — categorias à esquerda (Janela, Tela inteira, Câmera, Vídeo e mídia, Imagem, Texto, Widget do kit, Outra cena, NDI), busca + grade 3 colunas de miniaturas reais (raio 8; selecionada com contorno 2 px `FG`; nome + resolução mono `FG_4`), rodapé com toggles (Mostrar cursor, Capturar áudio da janela) e “Cancelar” + primário “Adicionar “{nome}””.
- **Pré-voo** (novo): ao clicar Transmitir abre um popover 380 px ancorado no botão: título “Pronto para transmitir” + resumo (cena · resoluções · fps); checklist (ícone check verde em círculo `INK_3`; atenção amarelo) com cada destino ligado (formato · bitrate mono), Microfone (com sinal · dB), destinos desconectados “fica de fora”; botão grande branco “Transmitindo em N” com preenchimento que avança em 3 s e contador em círculo preto; ao zerar inicia a transmissão. “Esc para cancelar” e opção “Não perguntar de novo” (persistida; quando ligada, Transmitir inicia direto).
- **Encerrar**: diálogo 420 px: “Encerrar a transmissão?” + “Você está ao vivo há {tempo} em {n} destinos. A gravação continua até você pará-la.” + botões “Continuar ao vivo” (secundário) e “Encerrar” (destrutivo).
- **Menu de contexto**: 240 px, raio 12, itens 30 px com ícone 14, atalho mono `FG_4` à direita, separadores hairline, “Remover” por último em vermelho.
- **Toasts**: canto inferior direito, 380 px, ícone em quadrado 30 px `INK_3` (verde concluído / amarelo atenção), título 600 + detalhe `FG_3`, no máximo uma ação.
- **Avisos fixos** (banners no topo do palco, para problemas contínuos): raio 12, erro = borda vermelha 35% + fundo vermelho 8%; atenção = amarelo 30%/6%; texto “**Título.** detalhe”; ações à direita. Somem quando o problema é resolvido.
- **Chat em janela própria**: viewport separada (egui multi-viewport) 420×640, título “Chat · PrismCast”, conteúdo = mesmo dock de chat com cabeçalho “● Ao vivo 01:24:07 · N” e chips (incluindo “Só eventos”). Fechar devolve o chat ao painel.

### 3.7 Primeiro uso

Tela cheia preta (não um card): marca + “PrismCast” no canto superior esquerdo, “Pular configuração” no direito; barra de progresso de 3 segmentos (240 px, 3 px) em que os segmentos concluídos acendem com o espectro (passo 1: vermelho→laranja; passo 2: até verde; passo 3: espectro completo); “Passo N de 3” mono; título 34/600; texto `FG_2`; escolhas em cartões com miniatura (selecionado contorno 2 px `FG`); botões “Voltar” (secundário) e “Continuar” (primário) 36 px.

### 3.8 Ícone e marca

- `build/icon.svg`: substituir pelo ícone novo (azulejo preto `#121214→#000` raio 22/100, triângulo de contorno `#F5F5F7`, feixe branco entrando pela esquerda, 6 faixas espectrais saindo pela direita). Use exatamente o SVG da seção “Ícone” do `docs/design/redesign.html` (o `<svg>` dentro de `.icon-hero`).
- Versões pequenas (≤ 32 px): use o símbolo `appicon-s` do HTML (traço grosso, 3 faixas).
- Regenerar `build/icon.png` (512), `build/128x128.png`, `build/128x128@2x.png` (256), `build/32x32.png` (versão pequena) e `build/icon.ico` (16, 24, 32, 48, 64, 128, 256 — 16–32 com a versão pequena). `site/favicon.svg` = versão pequena.
- `paint_prism_logo` (marca dentro do app): triângulo em contorno `FG` 1.6 px + feixe branco entrando + 3 traços (vermelho, amarelo, azul) saindo, como o símbolo `mark` do HTML.

---

## 4. Regras de implementação

1. Não mude comportamento do motor nem comandos RPC; é um redesign visual + UX. O teste `ui_engine_contract` deve continuar passando.
2. Todo texto novo de interface passa por `tr("…")` e ganha entrada em inglês no catálogo `EN` de `src-rust/native_ui/i18n.rs` (o teste `every_tr_call_has_an_english_entry` falha se faltar).
3. Use as funções/constantes de `src-rust/native_ui/theme.rs` (tokens, botões, linhas, chips, kbd). Se precisar de um componente novo, crie-o lá — não espalhe cores literais pelos painéis.
4. Layout responsivo: respeite `LayoutMetrics` (`WidthClass S/M/L/Xl`, `HeightClass Short/Compact/Regular`). Nada pode sobrepor ou cortar texto de 960×600 a 3840×2160. Textos longos: reticências.
5. Antes de terminar, rode e deixe passando:
   - `cargo fmt --all`
   - `cargo clippy --all-targets -- -D warnings`
   - `cargo test --lib native_ui` e `cargo test --test ui_engine_contract`
   - (snapshots `tests/ui_snapshots.rs` vão mudar: atualize com `PRISMCAST_UPDATE_SNAPSHOTS=1 cargo test --test ui_snapshots`)
6. Para ver o app de verdade numa resolução: `PRISMCAST_WINDOW_SIZE=1366x768 PRISMCAST_START_TAB=studio` (tabs: studio, widgets, destinations, lan, settings) — veja o script `scripts/ui-shot.sh`.
