# the plan's models, as `collab login openai` keeps them: the member's window
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-login.json" <<'EOF'
{"issuer":"https://auth.openai.com","access_token":"fake","scopes":["chatgpt.tokens.use.direct"]}
EOF
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","window":500000},{"slug":"gpt-daybreak-blue-latest","display_name":"Daybreak Blue","window":272000}]
EOF
