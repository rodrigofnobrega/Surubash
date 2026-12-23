# Surubash

Terminal para Linux que mantém os terminais vivos com o programa fechado e mostra o estado de cada um na barra lateral. Reconhece o Claude Code: indica quando ele processa, espera por você ou está com o contexto alto.

![Janela do Surubash com três agentes na barra lateral](docs/captura.png)

O comportamento completo está no [SPEC.md](SPEC.md), e a interface, no [DESIGN.md](DESIGN.md).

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

## Desempenho

O tempo de abertura foi medido e está no [SPEC.md](SPEC.md). As metas de memória e de quadros por segundo não foram medidas na versão final.
