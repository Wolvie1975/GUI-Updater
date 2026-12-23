# System Updater

One button upgrades a Fedora system and shows progress from start to finish. See the [build spec](docs/build-spec.md).

Only the demo works so far. It plays a fake upgrade and changes nothing on the system.

```bash
cargo run -- --demo            # pick other runs from the menu in the title bar
cargo run -- --demo=failure    # or start with one
cargo test                     # quick tests
scripts/ui-test.sh             # plays every run in the real window, off screen
```

`daemon-test` runs a real upgrade and prints every signal. It refuses to run outside a virtual machine; `scripts/vm.sh` manages the test VMs.
