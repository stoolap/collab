#!/bin/sh
STAY=15 sh "$SHOTS/mcp.sh" bob post '{"kind":"finding","body":"@you The lexer now reports an unclosed string at the end of the file."}'
