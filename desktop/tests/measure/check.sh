#!/bin/sh
set -eu
cd "$(dirname "$0")"

find . -type f \( -name '*.mjs' -o -name '*.js' \) -exec sh -eu -c '
    for file do node --check "$file"; done
' check-js {} +
find . -type f -name '*.sh' -exec sh -eu -c '
    for file do sh -n "$file"; done
' check-sh {} +
find . -type f -name '*.py' -exec python3 -c '
import ast, sys, tokenize
for path in sys.argv[1:]:
    with tokenize.open(path) as source:
        ast.parse(source.read(), filename=path)
' {} +
