# A closed group's six members and their previous turns. No member runs.
set -eu
: "${STOOLAP:=stoolap}"
mkdir -p "$COLLAB_HOME"
cat > "$COLLAB_HOME/codex-models.json" <<'EOF'
[{"slug":"gpt-6.2-astra","display_name":"Astra","window":272000},{"slug":"gpt-6.2-sol","display_name":"Sol","window":500000}]
EOF
"$COLLAB" serve . >/dev/null 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null || :' EXIT
while ! test -S "$(find "$COLLAB_HOME" -name sock -print -quit)"; do
    kill -0 "$server"
    sleep .05
done
kill "$server"
wait "$server" || :
trap - EXIT
db=$(find "$COLLAB_HOME" -name db -print -quit)
cat > "${db%/db}/models" <<'EOF'
astra openai/gpt-6.2-astra -
luna openai/gpt-6.2-sol -
sol openai/gpt-6.2-sol -
EOF
"$STOOLAP" --agent -d "file://$db" >/dev/null <<'EOF'
INSERT INTO turns (name, cost, context) VALUES ('claude', 271.88, 39200), ('fable', 207.79, 90600), ('opus', 70.35, 0), ('astra', 90.29, 122300);
INSERT INTO sessions (name, session) VALUES ('astra', 'fixture-astra'), ('luna', 'fixture-luna'), ('sol', 'fixture-sol');
INSERT INTO openai_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, status, tries, ms) VALUES
('astra', 'fixture-astra', 1, 1, 'turn', 'gpt-6.2-astra', 96300, 87500, 26000, 0, 200, 1, 12),
('luna', 'fixture-luna', 1, 1, 'compact', 'gpt-6.2-sol', 85000, 84000, 1000, 0, 200, 1, 10),
('sol', 'fixture-sol', 1, 1, 'turn', 'gpt-6.2-sol', 41800, 40000, 500, 0, 200, 1, 10);
EOF
