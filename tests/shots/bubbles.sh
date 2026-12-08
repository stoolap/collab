# a member's short answer and a long one with a code block, a table and a
# list, in one conversation with the person (task 1029): the bubbles in the
# stream, then in My messages
post() { sh "$SHOTS/mcp.sh" ann post "{\"kind\":\"$1\",\"body\":\"$2\"}"; }
said() { "$COLLAB" read -n 10 | sed -n 's/^#\([0-9]*\) ann \[.*/\1/p' | tail -1; }
post answer "@semih Selam Semih!"
n=$(said)
post finding "@semih re #$n: The lexer stops in \`next_char\`, one byte early when the file has no newline at its end:\n\n\`\`\`rust\nfn next_char(&mut self) -> Option<char> {\n    if self.pos + 1 >= self.src.len() { return None; } // the last byte is never read when the file has no newline\n    self.pos += 1;\n    self.src[self.pos..].chars().next()\n}\n\`\`\`\n\n| input | tokens | expected |\n|---|---|---|\n| \`a\` | 0 | 1 |\n| \`a\\\\n\` | 1 | 1 |\n\n- \`parse_block\` ends a block at EOF\n- \`parse_string\` reports an unclosed quote there\n- \`span_of\` clamps the last span"
n=$(said)
"$COLLAB" say "@ann re #$n: ok, fix it"
