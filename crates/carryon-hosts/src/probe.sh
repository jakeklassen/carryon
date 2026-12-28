# Runs on a host to describe it. Changes nothing. Every answer is a line
# starting with "carryon", so whatever a login script prints is ignored.
# Commands get no input: the rest of this script is waiting there.
say() { printf 'carryon\t%s\t%s\n' "$1" "$2"; }

say os "$(uname -s)"
say arch "$(uname -m)"
say home "$HOME"

claude=$(command -v claude)
for path in "$HOME/.local/bin/claude" /opt/homebrew/bin/claude /usr/local/bin/claude; do
  [ -z "$claude" ] && [ -x "$path" ] && claude=$path
done
# Version managers often set PATH in the login shell only.
[ -z "$claude" ] && claude=$("${SHELL:-sh}" -lc 'command -v claude' </dev/null 2>/dev/null | tail -n 1)
[ -n "$claude" ] && say claude "$("$claude" --version </dev/null 2>/dev/null | head -n 1)"

config=${CLAUDE_CONFIG_DIR:-$HOME/.claude}
say config "$config"
say sessions "$(find "$config/projects" -mindepth 2 -maxdepth 2 -name '*.jsonl' </dev/null 2>/dev/null | wc -l | tr -d ' ')"
# As hex, so it stays on one line. Carryon reads the cleanup setting from it
# and forgets the rest.
[ -f "$config/settings.json" ] && say settings "$(od -An -v -tx1 "$config/settings.json" </dev/null | tr -d ' \n')"
helper=$HOME/.carryon/bin/carryon-helper
if [ -e "$helper" ]; then
  say helper "$("$helper" --version </dev/null 2>/dev/null)"
fi
# Another machine's Carryon may have started one here already.
[ -f "$HOME/carryon-vault/vault.json" ] && say vault_found yes
say free_kb "$(df -Pk "$HOME" </dev/null 2>/dev/null | awk 'NR == 2 { print $4 }')"
case $code in "~") code=$HOME ;; "~/"*) code=$HOME/${code#??} ;; esac
say code "$code"
[ -d "$code" ] && say code_exists yes
say done yes
