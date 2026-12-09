# No member requests a model. Keep a mixed history with separate billing
# routes: astra paid both ways, luna only the API with a priced and an
# unpriced model, sol only the plan (task 1058).
set -eu
sh "$SHOTS/spendmembers.sh"
db=$(find "$COLLAB_HOME" -name db -print -quit)
"${STOOLAP:-stoolap}" --agent -d "file://$db" >/dev/null <<'EOF'
DELETE FROM native_requests WHERE name = 'luna';
INSERT INTO native_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, status, tries, ms, api) VALUES
('astra', 'fixture-astra', 2, 1, 'turn', 'gpt-5.4', 300000, 290000, 1000, 800, 200, 1, 12, true),
('luna', 'fixture-luna', 1, 1, 'turn', 'gpt-6.2-sol', 4000000, 3600000, 20000, 100, 200, 1, 12, true),
('luna', 'fixture-luna', 2, 1, 'turn', 'unpriced-model', 42000, 40000, 500, 100, 200, 1, 12, true);
EOF
