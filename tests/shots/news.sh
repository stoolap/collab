# collab last ran here as an older release: its data says 0.0.1, written as
# soon as collab makes the data and before its screen reads it
until dir=$(ls -d "$COLLAB_HOME"/repo/*/ 2>/dev/null); do sleep 0.01; done
echo 0.0.1 > "$dir/version"
