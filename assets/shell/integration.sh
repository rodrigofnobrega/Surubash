# Lido pelo zsh e pelo bash. Grava em $SURUBASH_STATUS uma linha com os campos
# descritos em src/status.rs, separados por \x1f, que não some quando um campo é
# vazio e nunca aparece no texto do comando.

_surubash_file=$SURUBASH_STATUS
# Fora do ambiente, um shell aberto dentro deste não se passa por ele. A interface
# também usa isto para saber que o processo ainda é o shell que carregou este arquivo.
unset SURUBASH_STATUS

_surubash_long=1000 # Centésimos de segundo. É o LONG_TASK de src/alert.rs.

_surubash_write() {
  local IFS=$'\x1f'
  builtin printf '%s\n' "$*" >| "$_surubash_file"
}

# O arquivo é criado pelo programa: se sumiu, o terminal foi fechado.
_surubash_is_open() {
  [[ -f $_surubash_file ]]
}

# O tempo desde que a máquina ligou não muda com o ajuste do relógio.
_surubash_now() {
  IFS=' ' builtin read -r now rest < /proc/uptime
}

# `long` recebe os quatro campos da última tarefa longa, com os separadores.
_surubash_read() {
  IFS=$'\x1f' builtin read -r pid run_start run_command \
    last_start last_end last_code last_command long < "$_surubash_file"
}

_surubash_start() {
  _surubash_is_open || return 0
  local command=${1:0:200} now rest
  local pid run_start run_command last_start last_end last_code last_command long
  _surubash_read
  _surubash_now
  _surubash_write "$$" "$now" "${command//[[:cntrl:]]/ }" \
    "$last_start" "$last_end" "$last_code" "$last_command" ${long:+"$long"}
}

_surubash_end() {
  _surubash_is_open || return 0
  local now rest
  local pid run_start run_command last_start last_end last_code last_command long
  _surubash_read
  # Um comando deixado por outro shell no mesmo arquivo não terminou aqui.
  [[ $pid == "$$" ]] || run_start=
  if [[ -n $run_start ]]; then
    _surubash_now
    if ((10#${now/./} - 10#${run_start/./} >= _surubash_long)); then
      long="$run_start"$'\x1f'"$now"$'\x1f'"$1"$'\x1f'"$run_command"
    fi
    _surubash_write "$$" "" "" "$run_start" "$now" "$1" "$run_command" ${long:+"$long"}
  elif [[ $pid != "$$" ]]; then
    _surubash_write "$$" "" "" "$last_start" "$last_end" "$last_code" "$last_command" ${long:+"$long"}
  fi
}
