# No member requests a model. Keep a mixed history with separate billing routes.
set -eu
sh "$SHOTS/spendmembers.sh"
db=$(find "$COLLAB_HOME" -name db -print -quit)
"${STOOLAP:-stoolap}" --agent -d "file://$db" >/dev/null <<'EOF'
INSERT INTO native_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, status, tries, ms, api) VALUES
('astra', 'fixture-astra', 2, 1, 'turn', 'gpt-5.4', 300000, 290000, 1000, 800, 200, 1, 12, true),
('luna', 'fixture-luna', 2, 1, 'turn', 'unpriced-model', 42000, 40000, 500, 100, 200, 1, 12, true);
EOF
