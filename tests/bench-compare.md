# Compare runtime cost

Run from your worktree on Linux. Use `cargo nextest`, `jq`, `perf`, `taskset` and `flock`. Select a quiet CPU with the `cpu-affinity` skill. Do not run other measurements or builds on that CPU or its SMT sibling during the probes.

```sh
bash tests/bench-compare.sh --cpu 2 --loops 2000 app::tsp::tests::render_cost::spend_panel_cost
```

The command measures `main` and `HEAD`, not uncommitted changes. Use `--base` and `--head` for other commits. The ignored Rust library test must use the same input on both commits. If the probe is new or changed, give `--patch /tmp/probe.patch`. Keep the patch separate from the product change; the command applies the same patch to both archived sources.

The probe reads `COLLAB_BENCH_LOOPS`. For zero loops, perform the same setup without the work. Print exactly one `COLLAB_BENCH <allocations> <bytes> <nanoseconds>` line with integer **totals** for the loop, not averages. The runner divides those totals by the loop count. It subtracts the zero-loop `perf` count from the full count for CPU instructions. See `spend_panel_cost` for an example. Set `BENCH_WITH_RECAP=1` to seed the same paid recap record on both sides when comparing the Spend panel.

The table gives the two commit IDs and the median and range of three runs for each of the four values. Record the values, CPU, loop count and fixture in your task. Do not treat a difference within the observed spread as a speedup.

The command keeps its debug target in `${TMPDIR:-/tmp}/collab-bench-$(id -u)/target`. It reuses the same source path and target on later runs. It does not write to either worktree. When no comparison is running, use the `rust-clean` skill to check the size and clean this cache:

```sh
bench=${TMPDIR:-/tmp}/collab-bench-$(id -u)
CARGO_TARGET_DIR="$bench/target" cargo clean --profile dev --manifest-path "$bench/src/Cargo.toml"
```

Run `bash tests/bench-compare-test.sh` to test the runner with a tiny Rust crate and fake hardware counters.
