# the plan's models, as `collab login openai` keeps them: the member's window
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","window":500000}]
EOF
# A fake sign-in; only tokens.py reports the plan's limits.
umask 077
printf '%s\n' '{"host_id":"shot","subject":"shot","access_token":"fake","scopes":["chatgpt.tokens.use.direct"]}' > "$COLLAB_HOME/codex-login.json"
