# Commands

```sh
cargo fmt --all --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
cargo run -p tandoor-cli -- devices
cargo run -p tandoor-cli -- smoke
cargo run -p tandoor-cli -- validate fixtures/demo/demo-room.bake.json
```

Regenerate the demo scene with Blender 5.3:

```sh
blender --background --python scripts/scenes/demo_room.py -- fixtures/demo
```
