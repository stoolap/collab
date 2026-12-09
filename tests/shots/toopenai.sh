# the plan's models and a fake sign-in, so a move to OpenAI opens no
# sign-in window; then, once
# collab is up, bob kept on the codex wrapper's model, as a start before
# the wrapper's end kept him: the scenario's relaunch reads it
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","window":500000}]
EOF
cat > "$COLLAB_HOME/codex-login.json" <<'EOF'
{"host_id":"fake","issuer":"https://auth.openai.com","access_token":"fake-token","scopes":["chatgpt.tokens.use.direct"]}
EOF
while [ -z "$(find "$COLLAB_HOME" -name collab.log 2>/dev/null)" ]; do sleep 0.2; done
data=$(dirname "$(find "$COLLAB_HOME" -name collab.log | head -1)")
echo "bob openai/gpt-6.2-sol -" > "$data/picks"
