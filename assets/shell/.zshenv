# O zsh lê este arquivo no lugar do ~/.zshenv. A pasta original é restaurada
# aqui para que o resto da configuração do usuário carregue normalmente.
_surubash_dir=$ZDOTDIR
if [[ -n ${SURUBASH_ZDOTDIR-} ]]; then
  export ZDOTDIR=$SURUBASH_ZDOTDIR
else
  unset ZDOTDIR
fi
unset SURUBASH_ZDOTDIR

if [[ -o interactive ]]; then
  source "$_surubash_dir/integration.sh"

  # Cada gancho repõe o outro, porque o .zshrc pode redefinir uma das listas.
  _surubash_preexec() {
    emulate -L zsh
    (( $precmd_functions[(I)_surubash_precmd] )) ||
      precmd_functions=(_surubash_precmd $precmd_functions)
    _surubash_start "${1:-$2}"
  }
  _surubash_precmd() {
    local code=$?
    emulate -L zsh
    (( $preexec_functions[(I)_surubash_preexec] )) ||
      preexec_functions=(_surubash_preexec $preexec_functions)
    _surubash_end $code
  }
  preexec_functions=(_surubash_preexec $preexec_functions)
  precmd_functions=(_surubash_precmd $precmd_functions)

  # Com SIGHUP, o zsh termina com 1, como em um `exit` após um erro. Este código
  # diz ao programa que o shell não terminou por vontade do usuário.
  TRAPHUP() {
    setopt no_check_jobs
    exit 129
  }
fi
unset _surubash_dir

[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
