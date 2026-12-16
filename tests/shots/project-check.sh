# An accepted first delivery whose manifest is only on the delivered branch.
. "$SHOTS/wait.sh"
shot_deadline 60
while ! wt=$(git worktree list --porcelain | sed -n 's/^worktree \(.*\/ann\)$/\1/p') || [ -z "$wt" ]; do shot_tick 'ann worktree' 0.2; done
printf '[workspace]\nmembers = []\n' > "$wt/Cargo.toml"
git -C "$wt" add Cargo.toml
git -C "$wt" -c user.name=ann -c user.email=ann@example.invalid commit -q -m 'Add the first tests'
STAY=35 sh "$SHOTS/mcp.sh" ann task '{"title":"Add the first tests"}' claim '{"id":1}' done '{"id":1,"note":"Added the first tests"}'
