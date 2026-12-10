# OpenTerm shell integration for bash. Used as --rcfile: replicates the login/interactive startup, then installs hooks.
if [ -n "$OPENTERM_LOGIN" ]; then
  # login semantics (bash ignores --rcfile for -l, so they are reproduced here)
  [ -f /etc/profile ] && . /etc/profile
  if [ -f ~/.bash_profile ]; then . ~/.bash_profile
  elif [ -f ~/.bash_login ]; then . ~/.bash_login
  elif [ -f ~/.profile ]; then . ~/.profile
  fi
else
  [ -f ~/.bashrc ] && . ~/.bashrc
fi
unset OPENTERM_LOGIN

[[ $- == *i* ]] || return 0
[[ -n "$__openterm_loaded" ]] && return 0
__openterm_loaded=1 __openterm_active= __openterm_prior= __openterm_wrapped=

__openterm_esc() {
  local LC_ALL=C s="$1" out="" i ch
  for ((i = 0; i < ${#s}; i++)); do
    ch="${s:i:1}"
    if [[ "$ch" == "\\" ]]; then
      out+='\\'
    elif [[ "$ch" == ";" || "$ch" < " " ]]; then
      out+=$(builtin printf '\\x%02x' "'$ch")
    else
      out+="$ch"
    fi
  done
  builtin printf '%s' "$out"
}

# DEBUG trap = preexec: fires once per entered command line
__openterm_dbg() {
  [[ -n "$COMP_LINE" ]] && return
  case "$BASH_COMMAND" in __openterm_*) return ;; esac
  [[ -n "$__openterm_active" ]] && return
  __openterm_active=1
  [[ "$PS1" == "$__openterm_wrapped" ]] && PS1="$__openterm_prior"
  local cl
  cl=$(HISTTIMEFORMAT= builtin history 1 | sed -e 's/^ *[0-9][0-9]* *//')
  builtin printf '\e]633;E;%s\a\e]133;C\a' "$(__openterm_esc "${cl:-$BASH_COMMAND}")"
}

__openterm_orig_pc=$(builtin printf '%s\n' "${PROMPT_COMMAND[@]}")
__openterm_prompt_cmd() {
  local s=$?
  if [[ -n "$__openterm_active" ]]; then
    builtin printf '\e]133;D;%s\a' "$s"
    __openterm_active=
  fi
  if [[ -n "$__openterm_orig_pc" ]]; then
    (exit "$s")
    eval "$__openterm_orig_pc"
  fi
  local p="${PWD//\%/%25}"
  builtin printf '\e]7;file://%s%s\a' "${HOSTNAME}" "${p// /%20}"
  if [[ "$PS1" != "$__openterm_wrapped" ]]; then
    __openterm_prior="$PS1"
    __openterm_wrapped='\[\e]133;A\a\]'"$PS1"'\[\e]133;B\a\]'
    PS1="$__openterm_wrapped"
  fi
  (exit "$s")
}
unset PROMPT_COMMAND
PROMPT_COMMAND="__openterm_prompt_cmd"
trap '__openterm_dbg' DEBUG
