# the models the plan lists, as `collab login codex` keeps them (task 941):
# the pickers show each as openai/<slug> with its display name
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","window":500000},{"slug":"gpt-6.1-terra","display_name":"GPT-6.1 Terra","window":500000}]
EOF
# a fake sign-in that allows the plan: the pickers list its models only then
umask 077
printf '%s\n' '{"host_id":"shot","subject":"shot","issuer":"https://auth.openai.com","access_token":"fake","scopes":["chatgpt.tokens.use.direct"]}' > "$COLLAB_HOME/codex-login.json"
