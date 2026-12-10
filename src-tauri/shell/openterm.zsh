# OpenTerm shell integration hooks for zsh: OSC 133 (prompt/command marks), 633;E (command line), OSC 7 (cwd).
[[ -o interactive ]] || return 0
(( ${+__openterm_loaded} )) && return 0
typeset -g __openterm_loaded=1 __openterm_active= __openterm_prior= __openterm_wrapped= __openterm_ret=0

__openterm_esc() {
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
__openterm_precmd_pre() {
  __openterm_ret=$?
  if [[ -n "$__openterm_active" ]]; then
    builtin printf '\e]133;D;%s\a' "$__openterm_ret"
    __openterm_active=
  fi
  local p="${PWD//\%/%25}"
  builtin printf '\e]7;file://%s%s\a' "${HOST}" "${p// /%20}"
}

# last hook: wraps whatever prompt the theme produced
__openterm_precmd_post() {
  if [[ "$PS1" != "$__openterm_wrapped" ]]; then
    __openterm_prior="$PS1"
    __openterm_wrapped=$'%{\e]133;A\a%}'"$PS1"$'%{\e]133;B\a%}'
    PS1="$__openterm_wrapped"
  fi
}

__openterm_preexec() {
  __openterm_active=1
  [[ "$PS1" == "$__openterm_wrapped" ]] && PS1="$__openterm_prior"
  builtin printf '\e]633;E;%s\a\e]133;C\a' "$(__openterm_esc "$1")"
}

precmd_functions=(__openterm_precmd_pre ${precmd_functions:#__openterm_precmd_*} __openterm_precmd_post)
preexec_functions=(${preexec_functions:#__openterm_preexec} __openterm_preexec)
