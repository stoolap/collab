# the plan's models, as `collab login codex` keeps them: the member's window;
# and a fake sign-in, so a move to native opens no sign-in window
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","window":500000}]
EOF
cat > "$COLLAB_HOME/codex-login.json" <<'EOF'
{"host_id":"fake","issuer":"https://auth.openai.com","access_token":"fake-token","scopes":["chatgpt.tokens.use.direct"]}
EOF
