# The README's Tern view: one read group, one approval and My messages.
split down
run "sleep 2" done
close
type "@ann Check the parser errors."
key Return
split down
run "sleep 6" done
close
settle 2
hover .tn-nd-card
click .tn-nd-x
click 420 772
move 100 100
wait 1000
shot readme-tern
