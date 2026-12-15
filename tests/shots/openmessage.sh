# ann's messages for the person (task 1825): the first while the pane shows,
# the second while another tab hides it, the third while another tab shows
# and the window has no focus, the fourth while the window only lost focus.
# Each waits for the scene's real-time sleeps.
post() { sh "$SHOTS/mcp.sh" ann post "{\"kind\":\"$1\",\"body\":\"$2\"}"; }
sleep 6
post question '@robin Should the lexer report an unclosed string at the end of the file, or at its last byte?'
sleep 16
post finding '@robin The lexer now reports an unclosed string at its last byte. The test pins the column.'
sleep 16
post question '@robin Can I merge the lexer fix?'
sleep 16
post finding '@robin The fix is on my branch.'
