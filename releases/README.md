# Releases

Ready-made RPM packages of System Updater. They are for Fedora 45 on a 64-bit Intel or AMD computer (`x86_64`).

| Version | Date | File |
| --- | --- | --- |
| 0.1.0 | 2026-12-23 | [system-updater-0.1.0-1.fc45.x86_64.rpm](system-updater-0.1.0-1.fc45.x86_64.rpm) |

## Install or update

Run these commands from this folder.

1. Check that the file is complete. It should say `OK`.

   ```bash
   sha256sum -c SHA256SUMS
   ```

2. Install it. The same command updates an older version.

   ```bash
   sudo dnf install --repo=fedora --repo=updates ./system-updater-0.1.0-1.fc45.x86_64.rpm
   ```

Use `dnf`, not `rpm -i`. The packages are not signed, and Fedora's `rpm` refuses unsigned packages.

## Use

Open **System Updater** from the app menu. The **Upgrade** button starts a real upgrade of every package, after asking for your password once.

To try the app without changing anything:

```bash
system-updater --demo
```

If the app says a repository was skipped because of its signing key, see the [main README](../README.md#if-a-repository-is-skipped-because-of-its-signing-key).

## Remove

```bash
sudo dnf remove system-updater
```

## Add a new release

Run these commands from the top folder of the project.

1. Change the version in `Cargo.toml` and `system-updater.spec`, and add a `%changelog` entry to the spec. Add the release to `data/io.github.Wolvie1975.SystemUpdater.metainfo.xml`. Run `cargo check` to update `Cargo.lock`.
2. Build the package:

   ```bash
   scripts/build-rpm.sh
   ```

3. Copy the new RPM here, replacing `VERSION`, and update the checksums:

   ```bash
   cp target/rpm/system-updater-VERSION-1.fc45.x86_64.rpm releases/
   (cd releases && sha256sum *.rpm > SHA256SUMS)
   ```

4. Add a row to the table above, and change the file name in the install command.
5. Commit the changes.
