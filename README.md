<img src="assets/icons/io.github.rodrigofnobrega.Surubash.svg" width="96" alt="">

# Surubash

Terminal para Linux que reúne vários terminais em uma janela, mantém todos vivos com o programa fechado e mostra o estado de cada um na barra lateral. Reconhece o Claude Code: indica quando ele processa, espera por você ou está com o contexto alto.

![Janela do Surubash com três agentes na barra lateral](docs/captura.png)

## Recursos

- **Terminais que continuam vivos:** fechar a janela não encerra o que roda neles. Ao reabrir, voltam com a tela e o histórico.
- **Restauração:** depois de desligar o computador, voltam grupos, nomes, pasta e histórico. Nenhum comando é executado de novo, exceto a conversa do Claude, que é retomada quando você abre o terminal dela.
- **Grupos:** organize os terminais em grupos recolhíveis e arraste para mudar a ordem.
- **Estado e avisos:** cada terminal mostra se está processando e há quanto tempo. Uma tarefa de 10 segundos ou mais avisa quando termina, com sucesso ou erro.
- **Agentes Claude:** cada agente aparece como processando, parado ou esperando você, com aviso quando precisa de resposta. A barra lateral mostra o contexto usado, com destaque a partir de 80%, além do modelo, da pasta e do nome da conversa.
- **Skills e plugins:** um painel lista os que estão instalados no Claude, com escopo.
- **Tema claro e escuro**, conforme a preferência do sistema.

A sua configuração do shell, do tmux e do Claude não é alterada.

## Atalhos

| Atalho | Ação |
|---|---|
| `Ctrl+Shift+T` | Novo terminal |
| `Ctrl+Shift+W` | Fechar o terminal |
| `Ctrl+Shift+R` | Renomear |
| `Ctrl+Tab` e `Ctrl+Shift+Tab` | Próximo terminal e anterior |
| `Ctrl+Shift+G` | Novo grupo |
| `Ctrl+Shift+Page Up` e `Ctrl+Shift+Page Down` | Mover para cima e para baixo |
| `Ctrl+Shift+L` | Ir para a barra lateral |
| `Ctrl+Shift+K` | Skills e plugins |
| `Ctrl++` e `Ctrl+-`, ou `Ctrl` e a roda do mouse | Aumentar e diminuir a letra dos terminais |
| `Ctrl+0` | Voltar a letra ao tamanho do sistema |

Com o foco no cabeçalho de um grupo, os três primeiros valem para ele: abrir um terminal dentro, apagar e renomear. `Shift+F10` abre o menu da linha.

## Dependências

O pacote é para o Arch Linux, com sessão do systemd. O `makepkg` instala o que faltar.

| Para | Pacotes |
|---|---|
| Usar | `gtk4`, `vte4`, `tmux`, `systemd` e as bibliotecas listadas no [PKGBUILD](packaging/arch/PKGBUILD) |
| Compilar | `base-devel`, `git` e `rust` (ou `rustup`, com uma versão estável instalada) |
| Opcionais | `zsh`; `wl-clipboard`, para copiar a partir do Claude; Claude Code, para os recursos de agente |

O indicador de estado funciona no bash e no zsh. Outros shells abrem sem ele.

## Instalar

```sh
sudo pacman -S --needed base-devel git
git clone https://github.com/rodrigofnobrega/Surubash.git
cd Surubash/packaging/arch
makepkg -si
```

Depois, abra o Surubash pelo menu de aplicativos. Se faltar memória ao compilar, use `CARGO_BUILD_JOBS=1 makepkg -si`.

## Atualizar

```sh
cd Surubash/packaging/arch
git pull
makepkg -sif
```

Os terminais abertos continuam rodando. Feche a janela e abra o programa de novo para usar a versão nova.

## Encerrar os terminais em segundo plano

Fechar a janela não encerra os terminais. Para encerrar um, feche-o pela barra lateral. Para encerrar todos, com tudo o que roda neles:

```sh
systemctl --user stop 'surubash-*.scope'
```

Os encerrados por esse comando voltam na próxima abertura, com o histórico salvo, mas sem os programas que rodavam.

## Desinstalar

1. Feche a janela e encerre os terminais com o comando acima.
2. Remova o pacote: `sudo pacman -R surubash`.

Seus dados não são apagados. Eles ficam em `~/.local/share/surubash`, ou em `$XDG_DATA_HOME/surubash`: nomes, grupos, estado, conversas a retomar e o histórico dos terminais, que pode conter segredos. Para apagar tudo, sem volta:

```sh
rm -r ~/.local/share/surubash
```

## Como funciona

A janela usa GTK4 e VTE. Cada terminal é uma sessão de um servidor tmux só do Surubash, separado do seu. É ele que mantém os processos vivos. Uma integração carregada no bash e no zsh informa o início e o fim de cada comando. O Claude informa o próprio estado por hooks e pela statusline, que o programa acrescenta só ao abri-lo. Se você já usa uma statusline, ela continua aparecendo.

Os detalhes estão no [SPEC.md](SPEC.md), e as regras da interface, no [DESIGN.md](DESIGN.md).

## Limitações

- O ambiente de referência é o KDE Plasma em Wayland, no Arch Linux.
- Nenhum processo sobrevive ao desligamento do computador: o terminal volta com um shell novo, abaixo do histórico.
- Uma queda pode perder até os últimos 10 segundos do histórico.
- O percentual de contexto é o que o Claude informa. Com a compactação automática ligada, ele mede a distância até ela, e não a janela inteira.

As demais estão em "Limitações conhecidas", no [SPEC.md](SPEC.md).

## Desenvolvimento

```sh
cargo run                         # abre com os seus dados reais
cargo test                        # unitários e integração com tmux e systemd
npm --prefix tests/e2e ci         # só na primeira vez
npm --prefix tests/e2e test       # ponta a ponta, com pastas temporárias
```

Os testes ponta a ponta usam o Playwright e abrem o programa em um navegador sem tela. Os do Claude usam o executável instalado, com uma API falsa local, e são pulados se ele não existir. Antes de enviar uma mudança, rode também `cargo fmt --check` e `cargo clippy --all-targets -- -D warnings`.

## Desempenho

Na versão de release, o terminal fica pronto em cerca de 240 ms, com pior caso de 290 ms em 40 aberturas. As metas de memória e de quadros por segundo não foram medidas na versão final. As condições estão no [SPEC.md](SPEC.md).

## Licença

[MIT](LICENSE)
