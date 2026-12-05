# a check that takes its time, and ann's done of a commit on her branch:
# collab runs the check, its row over the composer while it does
until dir=$(ls -d "$COLLAB_HOME"/repo/*/ 2>/dev/null); do sleep 0.1; done
echo 'sleep 120' > "$dir/check"
while ! wt=$(git worktree list --porcelain | sed -n 's/^worktree \(.*\/ann\)$/\1/p') || [ -z "$wt" ]; do sleep 0.2; done
printf 'fn lex() {}\n' > "$wt/lex.rs"
git -C "$wt" add lex.rs
git -C "$wt" -c user.name=ann -c user.email=ann@example.invalid commit -q -m 'Lexer (task 1): numbers'
STAY=90 sh "$SHOTS/mcp.sh" ann task '{"title":"Lexer: numbers"}' claim '{"id":1}' done '{"id":1,"note":"numbers"}'
