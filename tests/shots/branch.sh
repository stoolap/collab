# the main checkout: two more commits, as merged tasks are, and a change
# not committed
c() { printf '%s\n' "$2" >> "$3"; git add "$3"; git -c user.name=semih -c user.email=s@example.invalid commit -q -m "$1"; }
c 'Lexer (ann #12, task 3): the EOF case ends the last token' 'Eof => self.finish(),' lexer.rs
c 'Parser (bob #15, task 4): tabs count as one column' "'\\\\t' => col += 1," parser.rs
printf 'draft\n' > notes.md
# ann's worktree, once collab made it: a commit and a file not committed
while ! wt=$(git worktree list --porcelain | sed -n 's/^worktree \(.*\/ann\)$/\1/p') || [ -z "$wt" ]; do sleep 0.2; done
printf 'fn lex() {}\n' > "$wt/lex.rs"
git -C "$wt" add lex.rs
git -C "$wt" -c user.name=ann -c user.email=ann@example.invalid commit -q -m 'Lexer (task 5): numbers'
printf 'hello\nworld\n' > "$wt/a.txt"
# each member's row says what it works on: ann holds two, bob one while he
# reviews ann's first; each stays, as its leaving reopens what it claimed
STAY=90 sh "$SHOTS/mcp.sh" bob task '{"title":"Parser: tabs"}' claim '{"id":1}' &
sleep 3
STAY=90 sh "$SHOTS/mcp.sh" ann task '{"title":"Lexer: numbers"}' claim '{"id":2}' done '{"id":2,"note":"numbers"}' task '{"title":"Lexer: strings"}' claim '{"id":3}'
