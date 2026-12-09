# no sign-in kept at all; once collab is up, bob kept on the codex
# wrapper's model, as a start before the wrapper's end kept him: the scenario's
# relaunch reads it
mkdir -p "$COLLAB_HOME"
while [ -z "$(find "$COLLAB_HOME" -name collab.log 2>/dev/null)" ]; do sleep 0.2; done
data=$(dirname "$(find "$COLLAB_HOME" -name collab.log | head -1)")
echo "bob openai/gpt-6.2-sol -" > "$data/picks"
