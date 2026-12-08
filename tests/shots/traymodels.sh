# The picker checks the local record even with a loopback Responses server.
# The shot runner gives each run its own COLLAB_HOME and fake token.
sh "$SHOTS/tokens.sh"
umask 077
printf '%s\n' '{"host_id":"shot","subject":"shot","access_token":"fake","scopes":["chatgpt.tokens.use.direct"]}' > "$COLLAB_HOME/codex-login.json"
