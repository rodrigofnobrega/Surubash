# Design do Surubash

Referência visual do programa. Toda interface nova segue este arquivo. As regras estão em `assets/theme/base.css`, e as cores, em `claro.css` e `escuro.css`.

## Direção: parede de azulejo

O Surubash fica aberto o dia todo ao lado de muito texto. A direção vem dos painéis de azulejo de Athos Bulcão em Brasília: uma parede azul contínua, vidrado claro e poucas figuras geométricas repetidas, em que a peça fora do padrão salta aos olhos.

- **Parede:** a barra de título e a barra lateral formam um L azul. É a identidade do programa e o lugar dos estados.
- **Vidrado:** o terminal, o painel, os menus e os diálogos usam uma superfície quase neutra, para não disputar com o conteúdo.
- **Ladrilho de estado:** cada terminal começa com um ladrilho de 13 px. A figura diz o estado, e uma palavra ou um tempo à direita confirma.
- **Linha selecionada:** tem a cor do fundo do terminal, como uma abertura na parede.

O azul não vira decoração dentro do vidrado: lá ele só marca ação, foco e título de lista. Sem gradientes, brilhos, cartões dentro de cartões nem barra colorida em um lado só.

## Cores

Use sempre os nomes, nunca o valor. `wall_*` vale sobre a parede; os demais, sobre o vidrado.

| Nome | Claro | Escuro | Uso |
|---|---|---|---|
| `wall` | `#1B4494` | `#142C63` | Barra lateral |
| `wall_deep` | `#153878` | `#0F2250` | Barra de título |
| `wall_hover` | `#2A54A6` | `#1E3B7D` | Ponteiro sobre linha ou botão |
| `wall_text` / `wall_muted` | `#FFFFFF` / `#C9D8F6` | `#F1F5FF` / `#AFC1EA` | Nome / texto de apoio |
| `wall_running` | `#FFFFFF` | `#FFFFFF` | Processando |
| `wall_waiting` | `#FFCF4A` | `#FFCF4A` | Esperando você, contexto alto |
| `wall_done` | `#8FE6B4` | `#7FDDA8` | Tarefa concluída |
| `wall_failed` | `#FFC4BA` | `#FF9F90` | Tarefa com erro |
| `glaze` | `#FBFCFE` | `#14161B` | Terminal, painel, linha selecionada |
| `glaze_raised` | `#FFFFFF` | `#1D2027` | Menus, campos, botões |
| `glaze_hover` / `glaze_line` | `#E3EAF7` / `#C3CEE3` | `#282D38` / `#373D4A` | Ponteiro / divisórias |
| `text` / `text_muted` | `#17213A` / `#4F5D7A` | `#E6E9F0` / `#A6AEBF` | Texto / apoio |
| `accent` | `#1B4494` | `#9DB8F5` | Ação principal, foco, cursor |
| `running`, `waiting`, `done`, `failed` | | | Os mesmos estados sobre o vidrado |

O amarelo pertence ao que espera pela pessoa. Não o use para mais nada além do contexto alto e do ícone, que mostra esse mesmo ladrilho.

`cargo test theme` calcula o contraste de cada par: 4,5:1 nos textos e 3:1 na borda dos campos. Um par novo em `base.css` entra também nesse teste.

### Terminal
A paleta de 16 cores está em `src/theme.rs`, uma por tema. Sobre o fundo do terminal, todas têm pelo menos 4,5:1, exceto a que se confunde com ele (0 no escuro, 15 no claro), com 3:1, porque os programas também a usam como fundo. A seleção de texto inverte texto e fundo.

### Tema claro e escuro
Vale a preferência do sistema, inclusive se ela mudar com o programa aberto. O GTK 4.20 ou mais novo a recebe do portal (`gtk-interface-color-scheme`). Antes dele, vale `gtk-application-prefer-dark-theme`, que o KDE grava no `settings.ini`. A base é sempre o tema padrão do GTK, e não o do sistema, para as medidas serem previsíveis.

## Tipografia

- Interface: a fonte do sistema, no tamanho que a pessoa escolheu. No terminal, a monoespaçada do sistema.
- Tamanhos relativos: 1,3em no título da tela vazia, 1,15em nos títulos do painel, 1em nos nomes, 0,92em nos detalhes e 0,88em nas notas.
- Peso 700 em título, grupo e nome com aviso. Um terminal sem aviso fica no peso normal.
- Tempos e contagens usam a classe `numeric`, para não balançar.

## Espaço e forma

- Passos de 2, 4, 6, 8, 12 e 24 px.
- Linha da barra lateral: 30 px, mais 1 px de margem em cima e embaixo. Agente Claude: 44 px, por causa da segunda linha. Dentro de grupo, recuo de 18 px.
- Cantos: 4 px em linhas, campos e botões; 6 px em menus. Ladrilhos têm cantos vivos, exceto onde a figura é o canto.
- Só menus e diálogos têm sombra.
- O botão de fechar só aparece na linha selecionada, sob o ponteiro ou com foco. O espaço dele fica reservado.
- Nomes longos terminam em reticências. A nota à direita nunca é cortada.

## Estados do terminal

A classe vai na **linha** (`gtk4::ListBoxRow`, que também tem a classe `terminal`), uma por vez. O CSS cuida do ladrilho, do nome e da nota, também na linha selecionada. O ladrilho é um `Label` com a classe `tile`; o nome tem a classe `name`, e a nota, `note`.

| Estado | Classe da linha | Figura do ladrilho | Texto do ladrilho | Nota |
|---|---|---|---|---|
| Sem estado conhecido | nenhuma | nenhuma, com o espaço mantido | | |
| Parado | `idle` | Quadrado vazado | | |
| Processando | `running` | Quarto de círculo cheio | | Tempo: `1:04` |
| Esperando você | `waiting` | Quadrado cheio, amarelo, e contorno na linha | `?` | `espera` |
| Tarefa concluída, não vista | `done` | Círculo cheio | | `feito` |
| Tarefa com erro, não vista | `failed` | Folha: dois cantos opostos redondos | `!` | `erro 1`, com o código |

- `done` e `failed` são o destaque da #7. Somem quando o terminal é aberto, e a linha volta para `idle` ou `running`.
- Se couber mais de um, vale o primeiro: `waiting`, `failed`, `done`, `running`, `idle`.
- O estado também vai por extenso na descrição acessível e na dica da linha.
- As figuras são feitas só com fundo, borda e raio no CSS. **Não use ícones do tema nas linhas:** o `gtk4-broadwayd`, usado nos testes, cai quando eles se repetem.

### Grupo
Linha com a classe `group`; dentro, `arrow`, `name` e `count`.

| Estado | Aparência |
|---|---|
| Aberto | `▾`, nome em negrito, total à direita |
| Recolhido | `▸`, nome em negrito, total à direita |
| Recolhido com o terminal aberto dentro | `◂` antes do total, com a classe `mark` |
| Recolhido com alerta dentro | A linha recebe `waiting`, `failed` ou `done`, na mesma prioridade. Antes do total aparecem o ladrilho (`tile`) e quantos terminais têm esse estado (`alert`) |

Um grupo aberto não repete o alerta: as próprias linhas o mostram.

### Agente Claude e contexto
A linha ganha a classe `agent` e uma segunda linha de texto, com a classe `context`, sob o nome. É ela que identifica o agente. Ao lado de uma nota, o texto pode perder o começo (`…alto · 86%`), mas o percentual nunca é cortado nem alarga a barra.

| Estado | Classe | Texto |
|---|---|---|
| Normal | `context` | `Claude · 41%` |
| Alto, a partir de 80% | `context high` | `contexto alto · 86%`, em etiqueta cheia |
| Sem dados | `context` | `Claude · sem leitura` |

### Detalhes do agente
Com um agente no terminal aberto, o pé da barra lateral mostra a classe `details`, separada por um traço `wall_line`: o nome da conversa (`name`) e, em duas colunas, Contexto, Tokens, Janela, Modelo e Pasta (`key` e `value`), em 0,88em. Sem agente, ela some.

- O que falta aparece como `sem leitura`, e uma conversa sem nome, como `Conversa sem nome`.
- A partir de 80%, o valor do contexto vira a mesma etiqueta cheia da linha: `86% · alto`.
- Textos longos terminam em reticências, exceto a pasta, que perde o começo. O texto inteiro fica na dica.

## Outras telas

- **Vazio** (`empty`): ladrilho grande, título (`title`), uma frase com o atalho e o botão principal (`suggested-action`).
- **Falta do tmux** (`empty`): a mesma página, em uma janela só dela, com o comando de instalação selecionável e "Tentar de novo".
- **Vazio em lista:** uma frase que diz por que não há nada, em `dim-label`.
- **Carregando** (`status running`): ladrilho de processando e "Carregando…", acima da lista. O conteúdo já lido continua visível.
- **Erro** (`status failed`): ladrilho de erro e uma frase com o motivo e o que ainda funciona.
- **Painel** (`panel`): duas listas sem moldura, cada uma sob um título e um traço azul. Linhas com a classe `item` e mais `active`, `inactive` ou `failed`; dentro, `name`, `scope` e `details`.
- **Diálogos:** pergunta com o nome do que será afetado, uma frase com a consequência e botões com o verbo da ação. O foco começa em "Cancelar".

## Ícone do programa

Quatro ladrilhos da parede. Em três, o quarto de círculo de "processando" se junta em um disco; o último saiu do padrão e virou o quadrado amarelo de "esperando você". É o que o programa faz: muitos terminais rodando e um que chama.

| Arquivo em `assets/icons/` | Uso |
|---|---|
| `io.github.rodrigofnobrega.Surubash.svg` | Lançador, janela e notificações |
| `io.github.rodrigofnobrega.Surubash-symbolic.svg` | 16 px em uma cor, onde o GTK pinta o ícone com a cor do texto |

- **Cores:** `wall` e `wall_hover` do tema claro alternados na parede, branco no disco e `wall_waiting` no quadrado. São fixas: o ícone é o mesmo nos dois temas.
- **Malha:** 128 unidades, em múltiplos de 8, para as bordas caírem em pixels inteiros a 16, 32, 48 e 128 px. O vão em volta do quadrado é de 8 unidades e não pode sumir: é ele que separa as figuras sem depender da cor.
- Não gire, não troque as cores conforme o estado, não ponha texto, sombra nem gradiente. O colorido já traz a própria margem e o próprio fundo.
- O simbólico não tem parede e só usa preenchimento, sem traço.

## Foco e movimento

- O foco do teclado é um contorno de 2 px: `wall_text` sobre a parede e `accent` sobre o vidrado, o que inclui a linha selecionada e o botão de fechar dela. Nunca o remova.
- Não há animação própria. O tempo que avança já mostra que algo roda, e uma animação contínua em cada linha custaria quadros ao terminal. As transições do GTK seguem a preferência do sistema por menos movimento.
