# ann, the group's only member, commits a task and finishes it: no member
# can review it, so the person does (run with MEMBERS=ann)
# collab up first: a read joins and leaves, holding nothing
sh "$SHOTS/mcp.sh" ann read '{}'
# ann's commit on her branch, in her worktree if collab made it, else in one
# of the script's own
wt=$(git worktree list --porcelain | sed -n 's/^worktree \(.*\/ann\)$/\1/p')
if [ -z "$wt" ]; then
  wt=$(mktemp -d)/ann
  git worktree add -q -B collab/ann "$wt"
fi
echo "Hello from ann" > "$wt/greeting.txt"
git -C "$wt" add greeting.txt
git -C "$wt" -c user.name=ann -c user.email=ann@example.invalid commit -qm "Add greeting"
# one session: leaving between the claim and the done reopens the task
exec sh "$SHOTS/mcp.sh" ann task '{"title":"Add greeting","claim":true}' done '{"id":1,"note":"Added greeting.txt."}'
