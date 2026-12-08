# bob is the group's advisor: his role kept in the data, written as soon
# as collab makes the data and before it loads the roles
until dir=$(ls -d "$COLLAB_HOME"/repo/*/ 2>/dev/null); do sleep 0.01; done
printf 'ann writer\nbob advisor\n' > "$dir/roles"
