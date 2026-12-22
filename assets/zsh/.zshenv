# O zsh lê este arquivo no lugar do ~/.zshenv. A pasta original é restaurada
# aqui para que o resto da configuração do usuário carregue normalmente.
if [[ -n ${SURUBASH_ZDOTDIR-} ]]; then
  export ZDOTDIR=$SURUBASH_ZDOTDIR
else
  unset ZDOTDIR
fi
unset SURUBASH_ZDOTDIR

if [[ -o interactive ]]; then
  zmodload zsh/datetime
  typeset -g _surubash_start=

  _surubash_event() {
    print -r -- "$EPOCHREALTIME"$'\t'"$SURUBASH_TERMINAL"$'\t'"$1" >> "$SURUBASH_EVENTS"
  }
  _surubash_preexec() {
    _surubash_start=$EPOCHREALTIME
    _surubash_event start
  }
  _surubash_precmd() {
    local code=$?
    [[ -n $_surubash_start ]] || return $code
    local -F 3 duration=$(( EPOCHREALTIME - _surubash_start ))
    _surubash_start=
    _surubash_event "end"$'\t'"$code"$'\t'"$duration"
    return $code
  }
  preexec_functions+=(_surubash_preexec)
  precmd_functions=(_surubash_precmd $precmd_functions)
fi

[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
