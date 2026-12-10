# Auri shell integration hooks for zsh: OSC 133 (prompt/command marks), 633;E (command line), OSC 7 (cwd).
[[ -o interactive ]] || return 0
(( ${+__auri_loaded} )) && return 0
typeset -g __auri_loaded=1 __auri_active= __auri_prior= __auri_wrapped= __auri_ret=0

__auri_esc() {
  builtin emulate -L zsh
  local LC_ALL=C str="$1" out="" i ch
  for (( i = 1; i <= ${#str}; ++i )); do
    ch="${str[i]}"
    if [[ "$ch" == '\' ]]; then
      out+='\\'
    elif [[ "$ch" == ';' || "$ch" < ' ' ]]; then
      out+=$(builtin printf '\\x%02x' "'$ch")
    else
      out+="$ch"
    fi
  done
  builtin print -rn -- "$out"
}

# first hook: must see the real $? of the finished command
__auri_precmd_pre() {
  __auri_ret=$?
  if [[ -n "$__auri_active" ]]; then
    builtin printf '\e]133;D;%s\a' "$__auri_ret"
    __auri_active=
  fi
  local p="${PWD//\%/%25}"
  builtin printf '\e]7;file://%s%s\a' "${HOST}" "${p// /%20}"
}

# last hook: wraps whatever prompt the theme produced
__auri_precmd_post() {
  if [[ "$PS1" != "$__auri_wrapped" ]]; then
    __auri_prior="$PS1"
    __auri_wrapped=$'%{\e]133;A\a%}'"$PS1"$'%{\e]133;B\a%}'
    PS1="$__auri_wrapped"
  fi
}

__auri_preexec() {
  __auri_active=1
  [[ "$PS1" == "$__auri_wrapped" ]] && PS1="$__auri_prior"
  builtin printf '\e]633;E;%s\a\e]133;C\a' "$(__auri_esc "$1")"
}

precmd_functions=(__auri_precmd_pre ${precmd_functions:#__auri_precmd_*} __auri_precmd_post)
preexec_functions=(${preexec_functions:#__auri_preexec} __auri_preexec)
