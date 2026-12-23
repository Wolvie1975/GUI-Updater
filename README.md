# System Updater

One button upgrades a Fedora system and shows progress from start to finish. See the [build spec](docs/build-spec.md).

```bash
cargo run                      # upgrades this computer once you press the button
cargo run -- --demo            # plays a fake upgrade; pick other runs in the title bar
cargo run -- --demo=failure    # or start with one
cargo test                     # quick tests
scripts/ui-test.sh             # plays every run in the real window, off screen
```

`daemon-test` runs a real upgrade and prints every signal. It refuses to run outside a virtual machine; `scripts/vm.sh` manages the test VMs.

## If a repository is skipped because of its signing key

The update service keeps its own list of trusted keys for package lists. If `sudo dnf upgrade` already trusts the repository, copy its key across once, after the app has run at least once. `NAME` is the start of the folder name, such as `mwt-packages`:

```bash
cd /var/cache/libdnf5 && for d in NAME-*; do sudo cp -r "$d/pubring" "/var/cache/dnf5daemon-server/$d/"; done
```
