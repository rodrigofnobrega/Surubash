# Surubash: especificação

Aplicativo gráfico em Rust, para Linux, que abre, organiza e acompanha vários terminais, com suporte específico a agentes Claude.

## Objetivos

- Reunir os terminais em uma janela, organizados em grupos.
- Mostrar o que está processando, há quanto tempo, e avisar quando termina.
- Mostrar o estado e o contexto de cada agente Claude.
- Não perder terminais ao fechar o programa.

## Requisitos funcionais

### Terminais
- **RF01** Abrir, renomear e fechar terminais.
- **RF02** Um terminal pode existir sem grupo.
- **RF03** Fechar um terminal que está processando pede confirmação.
- **RF04** Quando o shell termina (`exit`), o terminal sai da lista.
- **RF22** Aumentar e diminuir a letra de todos os terminais, sem mudar a da interface. O tamanho continua o mesmo ao reabrir.

### Grupos
- **RF05** Criar, renomear e apagar grupos. Há um só nível: não existem grupos dentro de grupos.
- **RF06** Abrir um terminal novo dentro de um grupo.
- **RF07** Mover um terminal para outro grupo ou tirá-lo do grupo, sem interromper o que roda nele.
- **RF08** Apagar um grupo encerra todos os terminais dele. A confirmação mostra quantos são e quantos estão processando.

### Estado e avisos
- **RF09** Cada terminal mostra se está processando ou parado.
- **RF10** Enquanto processa, mostra há quanto tempo.
- **RF11** Ao terminar uma tarefa de 10 segundos ou mais, envia notificação do sistema e destaca o terminal na barra lateral. O terminal em foco não gera aviso.
- **RF12** O destaque some quando o terminal é aberto.

### Agentes Claude
- **RF13** Mostrar se o agente está processando, parado ou esperando o usuário, com tempo contado por turno.
- **RF14** Avisar quando o agente espera uma resposta ou permissão, seja qual for a duração do turno. O terminal em foco não gera aviso.
- **RF15** Mostrar o contexto do agente: percentual da janela usada, modelo, pasta e nome da sessão.
- **RF16** Listar as skills instaladas, com escopo.
- **RF17** Listar os plugins instalados, com escopo, versão e se estão ativos.

### Persistência
- **RF18** Fechar o programa não encerra os terminais nem os processos deles.
- **RF19** Ao reabrir, os terminais vivos voltam com a tela e o histórico.
- **RF20** Depois de desligar o computador, voltam grupos, nomes, pasta atual, histórico da tela e a conversa do Claude. Isso inclui o que aconteceu com o programa fechado.
- **RF21** Uma tarefa que termina com o programa fechado aparece destacada ao reabrir. Não há notificação nesse momento.

## Requisitos não funcionais

- **RNF01** Funciona no Linux em Wayland. O ambiente de referência é KDE Plasma no Arch.
- **RNF02** Metas de desempenho, na versão de release:
  - Terminal pronto para uso em até 300 ms após abrir o programa.
  - Até 300 MiB de memória (PSS) com 10 terminais e histórico cheio, sem contar o que roda neles além do shell.
  - Pelo menos 50 quadros por segundo e nenhuma pausa acima de 100 ms com 20 mil linhas por segundo de saída.
- **RNF03** O histórico salvo pode conter segredos. Os arquivos são legíveis apenas pelo usuário (`0600`).
- **RNF04** O programa não altera a configuração do Claude nem a do shell do usuário.
- **RNF05** As ações principais são acessíveis pelo teclado, e o estado não é indicado só por cor.

## Limite da persistência

Nenhum processo sobrevive ao desligamento. Encerrar a sessão do usuário também pode encerrar os terminais. A restauração ocorre ao abrir o programa, para todo terminal registrado que não tem mais sessão no tmux e cujo shell não terminou por conta própria. Nesse caso, o terminal é recriado com um shell novo na mesma pasta, abaixo do histórico salvo. Comandos comuns não são reexecutados, porque repeti-los pode causar dano. A conversa do Claude é retomada com `claude --resume <session-id>`.

## Arquitetura

| Parte | Escolha | Motivo |
|---|---|---|
| Interface | GTK4 + VTE (`gtk4`, `vte4`) | Componente de terminal maduro, sem escrever emulação própria |
| Sessões | tmux em servidor privado (`-L surubash`) | Mantém os processos vivos sem um daemon próprio |
| Estado salvo | JSON e histórico em `~/.local/share/surubash/` | Simples de inspecionar e recuperar |
| Eventos | Gravados em disco pelos hooks; a interface observa a pasta (`gio::FileMonitor`) | O estado continua certo depois de fechar e reabrir o programa, sem um socket para manter |
| Salvamento | O mesmo binário, sem janela, iniciado junto com o servidor tmux | Salva pasta e histórico também com o programa fechado |

Cada terminal da interface se conecta a uma sessão do tmux. O tmux usa configuração própria, sem barra nem tecla de prefixo, e não lê a do usuário. O servidor é iniciado em um escopo próprio do systemd (`systemd-run --user --scope`), separado do processo da janela. As variáveis `TMUX` e `TMUX_PANE` são removidas do shell, para que os programas se comportem como em um terminal comum.

Cada terminal tem um identificador interno (UUID), que é o nome da sessão no tmux e do arquivo de histórico. O nome exibido é texto livre e nunca é usado como alvo do tmux nem como nome de arquivo.

Os nomes, os grupos e a ordem ficam em `state.json`, gravado pela janela a cada mudança. Só ela grava esse arquivo, e o tmux não guarda nomes. Campos novos precisam de valor padrão, para que arquivos antigos continuem legíveis. Ao abrir, o programa compara o arquivo com as sessões do tmux:

| Situação | Resultado |
|---|---|
| Sessão viva com registro | Aparece com o nome e na ordem salvos |
| Sessão viva sem registro | Aparece no fim, com nome padrão |
| Registro sem sessão, com marca em `ended/<id>` | O shell terminou por conta própria: registro e arquivos são apagados |
| Registro sem sessão e sem marca | O terminal é restaurado, com o mesmo identificador, grupo e posição |
| Arquivo ilegível | É renomeado para `state.json.ilegivel-<data>`, com aviso, e as sessões vivas aparecem com nomes padrão |

A lista `lost` guarda os terminais que terminaram com a janela aberta sem que ninguém os encerrasse, como na queda do servidor. Eles saem da barra lateral e são restaurados na próxima abertura.

`state.json` tem quatro campos:

| Campo | Conteúdo |
|---|---|
| `terminals` | Identificador e nome dos terminais, na ordem da barra lateral |
| `lost` | O mesmo, para os que esperam a próxima abertura |
| `layout` | Lista de `{"terminal": id}` e `{"group": {"id", "name", "collapsed", "terminals": [id]}}`, na ordem da barra lateral |
| `zoom` | Tamanho da letra dos terminais, em porcentagem da fonte do sistema: de 50 a 300, de 10 em 10. Só é gravado se for diferente de 100. Um valor fora do limite é ajustado, e um que não seja número vale 100 |

`layout` inclui os identificadores de `lost`. É assim que um terminal perdido lembra o grupo e a posição: restaurá-lo é passar o registro de `lost` para `terminals`. Um grupo só guarda identificadores de terminais, então o formato não permite grupo dentro de grupo. Sem nenhum grupo, `layout` não é gravado e vale a ordem das listas, com os perdidos antes dos vivos.

Os outros arquivos ficam em pastas com um arquivo por terminal, de nome `<id>`:

| Pasta | Conteúdo | Quem grava |
|---|---|---|
| `history` | Histórico, com cores | Salvamento sem janela, a cada 10 segundos |
| `folder` | Caminho da pasta atual | Salvamento sem janela, a cada 10 segundos |
| `status` | Estado do shell | Integração do shell |
| `restore` | Texto mostrado acima do shell novo. Some 2 segundos depois | Janela, ao restaurar |
| `seen` | Aviso já visto. O dos turnos do Claude fica em `<id>.claude` | Janela |
| `ended` | Vazio: marca o fim voluntário do shell | tmux |
| `agent` | Estado e contexto do Claude | Hooks e statusline do Claude e janela, com trava |
| `settings` | Opções passadas ao Claude: os hooks, a statusline e o `--settings` do usuário | Função `claude` |
| `resume` | Conversa a retomar quando o terminal for aberto | Janela, ao restaurar |

O shell de cada terminal roda em um escopo próprio do systemd, `surubash-<id>.scope`. Fechar o terminal para esse escopo: os processos recebem SIGTERM e SIGHUP e, após 2 segundos, SIGKILL. Isso alcança também os processos em segundo plano e os que saíram da árvore do shell. Quando o shell termina sozinho (`exit`), processos desvinculados dele continuam, como em um terminal comum. Nos dois casos os arquivos salvos do terminal são apagados.

A confirmação ao fechar aparece quando a integração do shell informa um comando em execução ou quando há um em primeiro plano, segundo o `/proc`. Sem a integração, laços só com comandos internos do shell não são percebidos. Tarefas em segundo plano nunca são.

### Restauração
- **Fim voluntário:** só `exit`, Ctrl+D ou o fim normal do shell tiram o terminal da lista, com o programa aberto ou fechado. Um shell encerrado por sinal volta na próxima abertura. É o que acontece no fim da sessão do usuário, quando o systemd para os escopos. O zsh termina com 1 ao receber SIGHUP, como em um `exit` após um erro, então a integração troca esse código por 129.
- **Tamanho do histórico:** as últimas 10 mil linhas, até 4 MiB por terminal. O que passa disso é descartado do começo. Restaurar várias vezes respeita os mesmos limites, e cada restauração acrescenta uma marca.
- **Tela alternativa:** com um programa como o vim aberto, é salva a tela normal que ele cobriu, e não a dele.
- **Conteúdo:** ao restaurar, só passam texto, cores e estilos. As outras sequências, inclusive links, são removidas.
- **Queda logo após restaurar:** o histórico salvo só é substituído depois de o texto antigo estar no tmux. Uma queda perde, no máximo, os últimos 10 segundos.
- **Pasta:** se a salva não existir mais ou não puder ser aberta, vale a do usuário.
- **Estado do shell:** o comando que estava em execução é descartado, porque o início dele conta desde que a máquina ligou. O último resultado e o aviso de uma tarefa longa já terminada continuam.

O salvamento sem janela só copia o estado do tmux para o disco. Se ele parar, os terminais continuam vivos.

**Decisão: tmux.** O protótipo atendeu à sobrevivência dos processos e às metas de desempenho, e os sinais visíveis do tmux foram resolvidos por configuração. Um daemon próprio exigiria manter emulação de terminal e histórico por conta própria, sem ganho nos casos medidos.

### Atalhos

| Ação | Atalho |
|---|---|
| Novo terminal | Ctrl+Shift+T |
| Renomear | Ctrl+Shift+R |
| Fechar terminal | Ctrl+Shift+W |
| Próximo e anterior | Ctrl+Tab e Ctrl+Shift+Tab |
| Copiar e colar | Ctrl+Shift+C e Ctrl+Shift+V |
| Novo grupo | Ctrl+Shift+G |
| Mover o terminal uma posição para cima ou para baixo | Ctrl+Shift+PageUp e Ctrl+Shift+PageDown |
| Ir para a barra lateral | Ctrl+Shift+L |
| Skills e plugins do Claude | Ctrl+Shift+K |
| Aumentar e diminuir a letra | Ctrl++ (ou Ctrl+=) e Ctrl+-, ou Ctrl e a roda do mouse |
| Voltar a letra ao tamanho do sistema | Ctrl+0 |

Os atalhos da letra também valem no teclado numérico. Ctrl+- deixa de chegar aos programas que o recebem como "desfazer"; para eles, continua valendo Ctrl+Shift+- (Ctrl+_).

Na barra lateral, as setas percorrem terminais e grupos, Shift+F10 ou a tecla Menu abre o menu do item, e Esc volta ao terminal. No cabeçalho de um grupo, Enter recolhe ou expande, a seta para a esquerda recolhe e a para a direita expande. Com o foco nele, os atalhos de novo terminal, renomear, fechar e mover valem para o grupo: abrem um terminal dentro dele, trocam o nome, apagam e movem o grupo inteiro.

No painel de skills e plugins, F5 atualiza, Enter mostra a descrição inteira do item e Esc fecha.

### Grupos
- **Mover:** arrastando a linha, pelo menu ou pelo teclado. Só a linha muda de lugar. O terminal e a conexão com o tmux continuam os mesmos.
- **Ao arrastar:** soltar sobre o cabeçalho põe o terminal no fim do grupo, e no terço de cima dele, antes do grupo. Soltar sobre um terminal põe antes ou depois dele. Soltar abaixo da lista tira do grupo.
- **Pelo teclado:** um terminal entra nos grupos expandidos, sai deles e passa por cima dos recolhidos.
- **Novo terminal:** abre solto, no fim da lista, salvo com o foco no cabeçalho de um grupo ou pelo menu do grupo. Abrir em um grupo recolhido o expande.
- **Recolher:** não troca de terminal. Se o terminal aberto estiver no grupo, ele continua na tela e com o foco, e o cabeçalho mostra `◂`. Esse espaço também serve para outros avisos sobre os terminais escondidos.
- **Ctrl+Tab:** pula os terminais de grupos recolhidos. Ao reabrir, o programa mostra o primeiro terminal visível.
- **Apagar:** um grupo vazio é apagado sem pergunta. Nos outros, se um terminal surgir ou começar a processar com a confirmação aberta, o programa pergunta de novo. Se um terminal terminar, a confirmação continua valendo.
- **Grupo vazio:** continua existindo, inclusive quando o último terminal dele termina ou o servidor tmux some. Se um grupo for apagado enquanto tem terminais em `lost`, eles passam a ficar soltos, na mesma posição.

### Estado do shell
Uma integração carregada só nos terminais do programa informa início, fim, duração e código de saída de cada comando. Há suporte a zsh e bash. Em outros shells, o terminal funciona sem indicador de estado.

A barra lateral mostra um ladrilho para cada estado, descrito no `DESIGN.md`, e um cronômetro enquanto um comando roda. A dica da linha traz o texto do comando e a duração e o código de saída do último.

O shell grava uma linha em `status/<id>`, substituída no início e no fim de cada comando. Cada terminal tem o seu arquivo, então não há gravação concorrente nem crescimento. O programa cria o arquivo com `0600` e o apaga junto com o terminal; o shell nunca o recria. Os campos são separados por `\x1f`:

| Campo | Conteúdo |
|---|---|
| 1 | Processo do shell |
| 2 e 3 | Início e texto do comando atual, vazios com o shell parado |
| 4 a 7 | Início, fim, código de saída e texto do último comando terminado |
| 8 a 11 | O mesmo, da última tarefa de 10 segundos ou mais. Só existem depois da primeira. Se só houve sessões do Claude, o 8 é um traço |

- **Tempo:** os instantes contam desde que a máquina ligou (`/proc/uptime`). Ajustar o relógio não afeta o cronômetro, e o tempo com a máquina suspensa é contado.
- **Texto do comando:** até 200 caracteres, em uma linha. Pode conter segredos, como o histórico. No bash ele vem do histórico e fica vazio quando `HISTCONTROL` ou `HISTIGNORE` pode ter descartado o comando.
- **zsh:** `ZDOTDIR` aponta para a integração só até o `.zshenv`, que restaura o valor do usuário. O resto da configuração e o histórico ficam nos lugares de sempre.
- **bash:** a integração é o `--rcfile`, que lê o `~/.bashrc`. O `/etc/bash.bashrc` é lido antes pelo próprio bash. Ela acrescenta um item ao fim de `PROMPT_COMMAND` e um trecho ao fim de `PS0`, sem usar `trap DEBUG`. Exige bash 5.1; antes disso, o terminal fica sem indicador.
- **Sem estado conhecido:** o indicador some quando o shell é trocado (`exec zsh`) ou morre, e enquanto outro shell interativo está aberto dentro dele.

### Avisos
Uma só regra, `alert::is_due`, decide se um fim gera aviso: a tarefa durou 10 segundos ou mais e o terminal não está em foco. Os turnos do Claude seguem a mesma regra.

- **Em foco:** o terminal selecionado, com a janela ativa. Com um diálogo ou o painel de skills na frente, nenhum terminal está em foco.
- **Destaque:** o ladrilho de concluída com `feito`, ou o de erro com `erro N`, no lugar do estado do shell e do cronômetro, que continuam na dica. Fica até o terminal ser aberto e sobrevive a fechar o programa.
- **Ao reabrir:** o programa mostra um terminal por conta própria. O destaque dele só some com a primeira tecla ou o primeiro clique na janela.
- **Interrupção:** Ctrl+C (código 130) e Ctrl+Z (148) não geram aviso nem destaque, porque são ação da própria pessoa.
- **Grupo recolhido:** o cabeçalho mostra o símbolo e quantos terminais têm aquele resultado. Prevalece o agente que espera a pessoa, depois o erro.
- **Notificação:** uma por terminal, trocada pela seguinte. O nome e o comando vão no título, que é sempre texto puro; no corpo, o KDE interpretaria marcação. Abrir ou fechar o terminal a retira.
- **Clique:** traz a janela, abre o terminal, sem expandir o grupo, e fecha o painel ou o diálogo que estiver na frente, o que equivale a cancelar. No Wayland, a janela usa a autorização que o serviço de notificações envia (`ActivationToken`), porque o GIO não a repassa.
- **Já visto:** `seen/<id>` guarda o início e o fim da última tarefa longa vista. Os instantes recomeçam quando a máquina liga, então só servem para reconhecer a mesma tarefa, e não para saber qual é a mais nova.

### Estado do Claude
Para o shell, uma sessão do Claude aberta é um único comando longo. Por isso, enquanto ela roda, o estado vem dos hooks do Claude:

| Evento | Estado |
|---|---|
| `UserPromptSubmit` | Processando |
| `Stop`, `StopFailure`, `Interrupt` | Parado |
| `PermissionRequest`, `Notification` (`agent_needs_input`, `elicitation_dialog`) | Esperando você |
| `PostToolUse`, `PostToolUseFailure`, `PostToolBatch` | Processando, após um pedido de permissão aprovado |
| `Notification` (`idle_prompt`) | Parado, se algum fim de turno não tiver sido informado |
| `SessionStart`, `SessionEnd` | Associa ou desassocia a sessão do terminal |

- **Pedido:** `PermissionRequest` dispara na hora em que ele aparece, também para perguntas do agente. `Notification` com `permission_prompt` só chega cerca de 6 segundos depois e não é usada.
- **Resposta:** nenhum evento dispara na aprovação, e o primeiro só vem quando a ferramenta termina. Por isso, conta como resposta um Enter ou um número de 1 a 9 digitado no terminal que espera uma permissão, seguido da troca do título do terminal de `✳` (parado) para `◐` ou `◑` (trabalhando). Só a tecla não basta: o Claude ignora a que chega nos primeiros instantes da pergunta. Sem a confirmação, como em uma versão com outro título, o terminal continua esperando até o próximo evento. Em perguntas do agente e na aprovação de um plano, vale o hook, que chega logo após a resposta. Recusar dispara `Interrupt`.
- **Ferramentas em paralelo:** só o fim da ferramenta que pediu a permissão, ou o do lote dela, tira a espera.
- **Fila:** uma mensagem enviada no meio de um turno entra nele depois do próximo lote de ferramentas. Se não houver outro, ela abre o turno seguinte, contado desde o envio.
- **Fim de turno:** um de 10 segundos ou mais segue `alert::is_due`. Interromper não gera aviso, e um erro da API aparece como `erro 1`. Sair do Claude não gera aviso pela sessão inteira.
- **Esperando você:** avisa seja qual for a duração, exceto no terminal em foco. O destaque só sai com a resposta, mesmo com o terminal aberto. Ao reabrir o programa, há só o destaque.
- **Validade:** o estado só vale enquanto o processo do Claude existe e o shell tem um comando em execução. Morto, suspenso com Ctrl+Z ou encerrado, vale o indicador comum. Um agente suspenso volta com a primeira mensagem.
- **Outros usos:** `claude -p`, os subcomandos e `--version` não marcam o terminal. Nos dois últimos nenhum hook dispara, e o `-p` é reconhecido por `CLAUDE_CODE_ENTRYPOINT`.
- **Fechar:** um agente parado não conta como processando ao apagar um grupo. Fechar o terminal dele pede confirmação mesmo assim, porque há uma conversa aberta.

**Integração.** A integração do shell define uma função `claude`, que chama `surubash --claude`. Ele grava as opções em `settings/<id>`, acrescenta `--settings` com esse arquivo e vira o Claude, no mesmo processo. Nada é escrito no `settings.json`, e os hooks do usuário continuam rodando. Com `--settings` repetido, o Claude 2.1.356 só usa o último. Por isso o do usuário é somado ao do programa em vez de passar ao lado dele. A statusline do programa entra no mesmo arquivo. Se as opções do usuário forem inválidas, o Claude abre sem os hooks e mostra o próprio erro.

Um alias do usuário continua valendo e chega à função. Uma função `claude` do usuário fica no lugar da do programa. Com ela, com um alias para o caminho completo ou com o executável chamado pelo caminho, o terminal mostra só o indicador comum.

**Gravação.** Cada hook executa `surubash --hook`, que não abre janela, não escreve nada e nunca falha para o Claude. Ele leva cerca de 20 ms e altera `agent/<id>` no lugar, com trava. Como em `status`, o arquivo é criado e apagado pelo programa, e um hook atrasado não o recria. Ele guarda o processo, a conversa, a pasta, o turno, a espera e o último turno longo, mas não o texto das mensagens nem o das ferramentas.

**Retomada.** Ao restaurar um terminal, a conversa vai para `resume/<id>` se o comando que a abriu ainda estava em execução quando o shell morreu. Sair do Claude a encerra. Um sinal, como no desligamento, não. Sem nenhuma mensagem, não há o que retomar. O shell abre na pasta da conversa e, na primeira vez que a pessoa abre o terminal, a janela digita nele `claude --resume <id>`. Assim valem a função, os aliases e o ambiente do usuário. O terminal que o programa mostra ao iniciar conta como aberto. Só um UUID válido é usado. Se a conversa não existir mais, o Claude mostra o motivo e o shell continua. Se o registro for inválido, o motivo aparece acima do prompt.

### Contexto do Claude
O Claude passa à statusline um JSON com o contexto, o modelo, a pasta e o nome da conversa. Ele a executa ao abrir, depois de cada resposta, ao compactar, limpar, retomar e renomear. O programa põe a sua no lugar da do usuário: `surubash --statusline` grava os dados em `agent/<id>` e, no mesmo processo, vira a do usuário. Isto foi conferido no Claude 2.1.356:

- **Percentual:** `context_window.used_percentage`, sem recalcular. Com a compactação automática ligada, ele é a parte usada do limite dela, e não da janela do modelo. Por isso, 80 mil tokens em uma janela de 1 milhão podem ser 20%.
- **Sem leitura:** antes da primeira resposta e depois de limpar ou compactar, o percentual vem nulo, e os tokens, zerados. A interface mostra `sem leitura`, nunca 0%.
- **Compactar:** o `SessionStart` com `compact` descarta a leitura. Uma statusline atrasada que traga os mesmos tokens de antes é ignorada.
- **Conversa e processo:** a leitura só vale para o processo e a conversa abertos. Ao limpar ou retomar dentro do Claude, o hook vem cerca de 300 ms antes da statusline. Ao abrir o Claude, os dois quase coincidem, e a leitura que chegar primeiro espera o hook.
- **Detalhes:** ficam no pé da barra lateral e só aparecem quando o terminal aberto tem um agente. Não tiram espaço do terminal.

**Statusline do usuário.** Continua com a mesma entrada, saída, cores, linhas e código de saída, e segue o que ele mudar com o Claude aberto. A precedência é a do Claude: `--settings`, `.claude/settings.local.json` na raiz do repositório (em um worktree, na da cópia principal) e na pasta, `.claude/settings.json` da pasta e `settings.json` do usuário, em `CLAUDE_CONFIG_DIR` ou `~/.claude`. `--setting-sources` é respeitado. O Claude soma as opções como `padding` entre os arquivos, então elas não são copiadas. Se a gravação falhar ou passar de 500 ms, a do usuário roda mesmo assim. Se o executável do programa sumir, roda a que valia quando o Claude abriu.

### Skills e plugins
- **Plugins:** `claude plugin list --json`, executado na pasta do terminal, porque os plugins ativos dependem do projeto. O executável é procurado no `PATH` e em `~/.local/bin`, que não está no `PATH` de programas abertos pelo menu. Depois de 15 segundos sem resposta, a consulta é cancelada. Uma falha é explicada no painel e só afeta os plugins e as skills deles.
- **Skills:** pastas pessoal (`~/.claude/skills`), de projeto, de plugins e da conta (`~/.claude/skills/synced`). `CLAUDE_CONFIG_DIR` substitui `~/.claude`. As skills embutidas não têm arquivo e não são listadas.
- **Skills de projeto:** `.claude/skills` da pasta do terminal até a raiz do repositório. Fora de um repositório, a busca sobe até a pasta pessoal, sem incluí-la, ou até a raiz do sistema. O Claude 2.1.356 faz o mesmo.
- **Skills de plugins:** pasta `skills` do plugin e as do campo `skills` do manifesto. As de plugins inativos aparecem com essa indicação.
- **Arquivos inválidos:** um `SKILL.md` ilegível, sem cabeçalho ou com cabeçalho malformado aparece no fim da lista como ignorado, com o motivo. Só os primeiros 64 KiB são lidos.

O conteúdo desses arquivos é exibido como texto puro, sem marcação.

## Resultados do protótipo

Medido em 22/12/2026 com Rust 1.91.1, GTK 4.24.1, VTE 0.84.2, tmux 3.8, Claude Code 2.1.356 e um i5-12500H.

### Versões
`gtk4` 0.10 e `vte4` 0.9. O `vte4` 0.10 depende do `gtk4` 0.11, que exige Rust 1.92.

### Comportamento
| Verificação | Resultado |
|---|---|
| Matar o cgroup do programa (`SIGKILL`) com um comando rodando | A sessão e o comando continuam |
| Gravação com o programa fechado | Histórico e fim do comando (código e duração) chegam ao disco |
| Configuração do tmux do usuário | Ignorada |
| Shift+Enter, cores, rolagem, seleção, copiar, colar e redimensionar | Funcionam no shell e no Claude |
| Hooks de `claude --settings` | Somam-se aos do usuário e aos do projeto; todos rodam |

O comportamento foi verificado com o backend Broadway do GTK e conferido manualmente no KDE Plasma, com o programa aberto pelo menu.

### Desempenho
Medido em um KWin aninhado, sem tela física.

| Medida | Com tmux | VTE sem tmux |
|---|---|---|
| Terminal pronto, com o servidor parado | 214 ms (pior: 401 ms) | |
| Terminal pronto, com o servidor já ativo | 208 ms (pior: 222 ms) | |
| Memória com 10 terminais vazios | 204 MiB | |
| Memória com 10 terminais e 10 mil linhas em cada | 256 MiB | |
| 20 mil linhas coloridas por segundo | 59 quadros/s, pausa de até 69 ms | 59 quadros/s, pausa de até 18 ms |
| Despejo de 29 MB coloridos de uma vez | 1,7 s, 34 quadros/s, pausa de até 215 ms | 0,35 s, 61 quadros/s, pausa de até 30 ms |

### Abertura depois do design completo
Medido em 22/12/2026, na versão de release, em um KWin sem tela (`kwin_wayland --virtual`), com pastas temporárias, `.zshrc` mínimo, barramento D-Bus próprio e sem portais. São 20 aberturas por linha, em duas rodadas alternadas com o protótipo (commit `aa751dc`), depois de uma abertura descartada para aquecer o cache. A máquina estava em uso, com cerca de 4 GB de memória disponíveis e o swap quase cheio.

O tempo vai até o que terminar por último: o primeiro quadro da janela ou o terminal (prompt na tela com o servidor parado, cliente conectado com ele ativo). Por isso, e pelo `.zshrc` diferente, os valores não se comparam com os da tabela anterior.

| Medida | Versão atual, mediana de cada rodada | Pior caso | Protótipo, mediana de cada rodada | Pior caso |
|---|---|---|---|---|
| Servidor parado | 237 e 244 ms | 290 ms | 202 e 205 ms | 220 ms |
| Servidor já ativo | 241 e 250 ms | 266 ms | 225 e 202 ms | 235 ms |

Com a memória da máquina esgotada, uma abertura chegou a 1,5 s. A memória com 10 terminais e os quadros por segundo não foram medidos depois do protótipo, por decisão de não fazer o teste de carga.

### Limitações conhecidas
- O VTE ignora OSC 52. Programas que só copiam por essa sequência não alcançam a área de transferência. O Claude copia pelo `wl-copy`, do pacote `wl-clipboard`.
- Com texto selecionado ou a tela rolada para cima, a saída nova só aparece ao voltar ao fim.
- Só o último comando e a última tarefa longa ficam gravados. Se duas tarefas longas terminarem com o programa fechado, só a segunda aparece.
- Um terminal aberto por uma versão anterior aos avisos grava só o último comando. Nele, um comando curto apaga a tarefa longa que terminou com o programa fechado. Na primeira abertura depois da atualização, uma tarefa longa já vista pode aparecer destacada.
- Clicar em uma notificação só funciona com o programa aberto. Por isso ele retira as que restam ao fechar, e o destaque continua.
- Recarregar um `.bashrc` que redefine `PROMPT_COMMAND` inteiro como lista, ou um `.zshrc` que redefine `precmd_functions`, deixa o terminal como processando até o comando seguinte.
- Uma conversa suspensa com Ctrl+Z não é retomada após reiniciar.
- Um terminal aberto por uma versão anterior à integração com o Claude mostra só o indicador comum.
- Uma statusline em configurações gerenciadas prevalece sobre `--settings`. Com ela, ou com `disableAllHooks`, o contexto fica `sem leitura`.
- Sem statusline do usuário, a do programa não mostra nada nem ocupa linha, mas o Claude deixa de exibir a dica `? for shortcuts` no rodapé, como com qualquer statusline.
- Logo após `claude --resume`, o Claude pode calcular o percentual sobre a janela inteira, e o valor sai menor que o real. Ele se corrige na resposta seguinte.
- Programas que ficam abertos, como editores, `ssh` e `sudo -s`, contam como um único comando em execução.
- Se o `/etc/zsh/zshenv` definir `ZDOTDIR`, a integração com o zsh não é carregada.
- Um `exit` nos 2 segundos seguintes à restauração não conta como voluntário, e o terminal volta na próxima abertura. É o que protege o histórico se o shell novo não conseguir abrir.
- Um `TRAPHUP` ou `trap … HUP` do `.zshrc` substitui o da integração. Nesse caso, o fim da sessão do usuário pode ser confundido com um `exit`.
- Mudanças na configuração do tmux só valem quando o servidor é reiniciado.
- Se o salvamento sem janela parar, ele só volta quando o servidor tmux for reiniciado.

## Testes

- `cargo test`: unitários e de integração com o tmux e o systemd do usuário.
- `npm --prefix tests/e2e test`: ponta a ponta, com o programa em um navegador sem tela, pelo Broadway. Antes da primeira vez, rode `npm --prefix tests/e2e ci` e, se faltar o navegador, `npm --prefix tests/e2e exec playwright install chromium-headless-shell`.

O teste ponta a ponta usa pastas temporárias e barramento D-Bus próprios e limpa tudo ao sair. Para rodar dois ao mesmo tempo, dê a cada um outro `SURUBASH_E2E_DISPLAY` (padrão 102). A porta é 8080 mais esse número, ou `SURUBASH_E2E_PORT`. As imagens ficam em `tests/e2e/capturas/`.

Os testes do Claude usam o executável de verdade, com uma API falsa em `127.0.0.1`, uma chave fictícia e `CLAUDE_CONFIG_DIR` temporário. Ele é procurado em `~/.local/share/claude/versions`, ou no caminho em `SURUBASH_E2E_CLAUDE`. Sem ele, esses testes são pulados.

O Broadway não implementa arrastar e soltar: o GTK aborta ao começar. Por isso, o teste de arrastar abre o programa em um KWin sem tela (`kwin_wayland --virtual`), com um ponteiro simulado.

## Instalação

O pacote do Arch fica em `packaging/arch` e compila a cópia local. O `PKGBUILD` não pode ficar na raiz, porque o `makepkg` usa e limpa uma pasta `src` ao lado dele.

- **Nome e ícone:** o `.desktop` e os ícones têm o identificador do programa, que também vai na janela e em `desktop-entry` de cada notificação. É por ele que o Plasma encontra os dois.
- **Sem o tmux:** o programa abre uma janela com o comando de instalação e "Tentar de novo", sem tocar na organização salva.
- **Atualização com o programa aberto:** o Linux acrescenta ` (deleted)` ao caminho do executável substituído. O programa o descarta, para os terminais criados depois usarem o executável novo.

## Fora do escopo

- Windows e macOS.
- Grupos aninhados.
- Terminais remotos e sincronização entre máquinas.
- Instalar, remover ou editar skills e plugins.
- Estado detalhado de agentes que não sejam o Claude.
