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

If the app says a repository was skipped because of its signing key, follow the next section.

## If a repository is skipped because of its signing key

Most computers never need this. It only affects repositories that sign their package list as well as their packages, such as GitHub Desktop's. Fedora's own repositories don't.

To see whether a computer has any:

```bash
grep -l '^repo_gpgcheck *= *1' /etc/yum.repos.d/*.repo
```

If that lists nothing, there is nothing to do. Otherwise, do this once for each repository the app skips, on each computer:

1. Run `sudo dnf upgrade`, and accept the repository's key if it asks and you trust it.
2. Open System Updater and press **Upgrade** once, so the update service creates its folder for the repository.
3. If the app says the repository was skipped, copy its key to the update service. Replace `NAME` with the repository's ID, which is the name in square brackets in its `.repo` file. For GitHub Desktop it is `mwt-packages`.

   ```bash
   cd /var/cache/libdnf5 && for d in NAME-*; do sudo cp -r "$d/pubring" "/var/cache/dnf5daemon-server/$d/"; done
   ```

4. Close the app, open it again and press **Upgrade**. The message should be gone.

If the update service's cache is ever cleared, repeat step 3.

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
