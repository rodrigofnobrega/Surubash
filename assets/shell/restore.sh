# Abre um terminal restaurado: mostra o histórico salvo, entra na pasta salva e vira
# o shell. Recebe a pasta de dados, o terminal e o comando do shell. Nada do que
# rodava antes é executado de novo. A conversa do Claude é retomada depois, pela janela.
text=$1/restore/$2
folder=$1/folder/$2
shift 2

cat -- "$text"
# Enquanto este arquivo existe, o histórico salvo não é substituído e o fim do shell
# não conta como voluntário. A espera dá tempo de o tmux ler tudo.
(
  {
    sleep 2
    [ -d "/proc/$$" ] && rm -f -- "$text"
  } < /dev/null > /dev/null 2>&1 &
)

# O `/.` protege um nome de pasta terminado em quebra de linha.
{ [ -s "$folder" ] && cd -- "$(cat -- "$folder"; echo /.)"; } 2> /dev/null || cd
exec "$@"
