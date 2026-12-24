# the plan's models and a fake sign-in, as `collab login openai` keeps them;
# no request leaves this machine: the shot only asks
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","window":500000}]
EOF
cat > "$COLLAB_HOME/codex-login.json" <<'EOF'
{"host_id":"fake","issuer":"https://auth.openai.com","access_token":"fake","scopes":["chatgpt.tokens.use.direct"]}
EOF
