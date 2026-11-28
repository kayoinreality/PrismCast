# PrismCast Studio v3.3.0 — Produtividade, loudness e GPU unificada (Windows & Linux)

### Novidades no estúdio
- **Paleta de comandos (`Ctrl+K`)**: busque e execute qualquer ação, como trocar de cena, adicionar fontes, entrar ao vivo, gravar, alternar modos ou abrir abas. A busca ignora acentos ("transicao" encontra "Transição").
- **Atalhos 1–9** trocam de cena na hora. A tecla aparece em cada linha da lista de cenas.
- **Loudness ITU-R BS.1770** no bus de saída: leitura momentânea (400 ms) e de curto prazo (3 s) em LUFS, na nova faixa **Saída** do mixer e na barra de status.
- **Pico retido** nos medidores (segura 1,5 s e depois cai).
- **Arraste para reordenar** cenas e fontes, com linha de inserção e desfazer.
- **Assistente de primeiro uso** em 3 passos: tela → microfone → destino. Dá para pular.
- **Idioma: Português ou English**, com troca em tempo real em Ajustes › Aparência.
- **Desfoque real na GPU** nas superfícies de vidro (Dual-Kawase do `egui-prismglass`). Pode ser desligado em Ajustes.

### Motor
- Motor e interface agora usam o mesmo **`wgpu` 30**, então só uma versão vai no binário.
- Status de live e de gravação chegam por **eventos do motor** a 1 Hz. A consulta a cada 2 s virou uma verificação de segurança a cada 15 s.
- O código da interface foi dividido em módulos (`panels/` e `rpc/`), passou por `cargo fmt` e `clippy` (agora obrigatórios no CI) e ganhou **testes de snapshot** com `egui_kittest`.

### Correções
- Os modais de saída, de filtros DSP e o assistente agora pintam o fundo de vidro na altura certa. Antes, ele cobria só a primeira linha.

### Compatibilidade
- Preferências antigas continuam válidas. Os campos novos (`language`, `realBlur`, `onboardingCompleted`) entram com valores padrão.
