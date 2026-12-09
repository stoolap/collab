# Run with PREPARE=1: a repository with no commit yet, its a.txt staged, so
# collab asks before the first member starts. Once the person picks the
# shared directory, ann commits in it and finishes a task: its done card
# says the change is already there
git update-ref -d HEAD
(
  while [ -z "$(find "$COLLAB_HOME" -name shared 2>/dev/null)" ]; do sleep 0.2; done
  # ann is placed in the root first: a commit before it would give ann a worktree
  sleep 5
  printf 'fn lex() {}\n' > lex.rs
  git add lex.rs
  git -c user.name=ann -c user.email=ann@example.invalid -c commit.gpgsign=false commit -q -m 'Lexer (task 1): tokens'
  STAY=90 sh "$SHOTS/mcp.sh" ann task '{"title":"Lexer: tokens"}' claim '{"id":1}' done '{"id":1,"note":"tokens"}'
) > /dev/null 2>&1 &
