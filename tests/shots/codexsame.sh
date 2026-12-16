# the plan's models, as `collab login openai` keeps them
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","window":500000}]
EOF
# A fake ChatGPT sign-in, and bin/codex signed in to the same account:
# the email in other letters' case is the same
umask 077
printf '%s\n' '{"host_id":"shot","issuer":"https://auth.openai.com","subject":"shot","email":"robin@example.test","access_token":"fake","scopes":["chatgpt.tokens.use.direct"]}' > "$COLLAB_HOME/codex-login.json"
printf '%s\n' '{"type":"chatgpt","email":"Robin@Example.test","planType":"pro"}' > "$COLLAB_HOME/codex-account.json"
