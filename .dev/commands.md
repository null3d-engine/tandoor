# Commands

```sh
cargo fmt --all --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
TANDOOR_GPU_REQUIRED=1 TANDOOR_RAY_QUERY_REQUIRED=1 cargo test --workspace
cargo run -p tandoor-cli -- devices
cargo run -p tandoor-cli -- smoke
cargo run -p tandoor-cli -- validate fixtures/demo/demo-room.bake.json
```

Check the scripts, the pages and the privacy rule:

```sh
python3 scripts/check_ci.py --self-test
python3 scripts/check_ci.py
python3 scripts/check_coverage.py --self-test
python3 scripts/check_mutation.py --self-test
python3 scripts/check_docs.py --self-test
python3 scripts/check_release.py --self-test
python3 scripts/scenes/demo_room.py --self-test
python3 scripts/visuals/bake_cycles.py --self-test
python3 scripts/visuals/quiet_gate.py --self-test
python3 scripts/visuals/benchmark_common.py --self-test
python3 scripts/visuals/benchmark_demo.py --self-test
python3 scripts/visuals/benchmark_chart.py --self-test
python3 scripts/visuals/tandoor_vs_cycles.py --self-test
python3 scripts/check_docs.py
python3 scripts/check_privacy.py
```

Regenerate the demo scene with Blender 5.3:

```sh
blender --background --python scripts/scenes/demo_room.py -- fixtures/demo
```
