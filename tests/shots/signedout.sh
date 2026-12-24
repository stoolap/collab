# the plan's models, and a sign-in the person ended (`collab logout openai --chatgpt`)
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","window":500000}]
EOF
cat > "$COLLAB_HOME/codex-login.json" <<'EOF'
{"host_id":"fake","issuer":"https://auth.openai.com","scopes":[],"signed_out_at":"2026-12-08T21:00:00Z"}
EOF
