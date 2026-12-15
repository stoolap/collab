# ann's question for the person comes while another tab shows (task 1831),
# then two posts for bob: the scene waits on them in real time, with
# collab's window over that tab.
post() { sh "$SHOTS/mcp.sh" ann post "{\"kind\":\"$1\",\"body\":\"$2\"}"; }
sleep 10
post question '@robin Should the lexer report an unclosed string at the end of the file, or at its last byte?'
sleep 16
post finding '@bob The lexer test is on my branch.'
sleep 10
post finding '@bob Running the whole suite now.'
