# ann's finding for the person, and a conversation on it long enough to fill
# My messages: each answer names the one before by "re #N" (the person's by
# `collab say`, which prints its id)
post() { sh "$SHOTS/mcp.sh" ann post "{\"kind\":\"$1\",\"body\":\"$2\"}"; }
# ann's last post, past collab's notices of her coming and going
said() { "$COLLAB" read -n 10 | sed -n 's/^#\([0-9]*\) ann \[.*/\1/p' | tail -1; }
post finding '@semih can you check the **EOF case**? The lexer stops one byte early when the file has no newline at its end: `lex(a)` gives no token while `lex(a + newline)` gives one. I think the fix is in `next_char`, but I would rather you look first, since the parser leans on that edge in three places and a change there moves every span by one.'
n=$(said)
n=$("$COLLAB" say "@ann re #$n: Which three places?" | tr -dc 0-9)
post answer "@semih re #$n: \`parse_block\` ends a block at EOF, \`parse_string\` reports an unclosed quote there, and \`span_of\` clamps the last span to the file's length."
n=$(said)
n=$("$COLLAB" say "@ann re #$n: Does span_of need the clamp once next_char is fixed?" | tr -dc 0-9)
post answer "@semih re #$n: No: with the last byte read, the end is the file's length already. The clamp goes, and its test turns into one for a file with no newline."
n=$(said)
n=$("$COLLAB" say "@ann re #$n: Good. And parse_string?" | tr -dc 0-9)
post answer "@semih re #$n: It reports the unclosed quote at the last byte, not one before it: its message moves by one column, and the test that pins it changes with it."
