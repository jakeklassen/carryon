# Runs on a host to check it can hold the vault: writes a file, reads it back
# and removes it. Creates the folder, readable by its owner alone.
say() { printf 'carryon\t%s\t%s\n' "$1" "$2"; }
umask 077
case $vault in "~") vault=$HOME ;; "~/"*) vault=$HOME/${vault#??} ;; esac
say vault "$vault"
if mkdir -p "$vault" </dev/null; then
  test_file=$vault/.carryon-test-$$
  if printf carryon > "$test_file" && [ "$(cat "$test_file" </dev/null)" = carryon ]; then
    say writable yes
  fi
  rm -f "$test_file" </dev/null
fi
say free_kb "$(df -Pk "$vault" </dev/null 2>/dev/null | awk 'NR == 2 { print $4 }')"
say done yes
