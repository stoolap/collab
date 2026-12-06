# the README's shot: two members answer the person, with a failing test,
# an edit, the test passing, and a look at the code
settle 3
type "@all where are we on the parser?"
key Return
settle 1
# real time for the plays: settle's waits are app time
split down
run "sleep 5" done
close
settle 2
shot readme
