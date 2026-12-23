#!/bin/sh
# Builds the RPM from the files git tracks, including uncommitted changes to them.
# The result goes in target/rpm.
set -eu
cd "$(dirname "$0")/.."
top=$PWD/target/rpm
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
spec_version=$(sed -n 's/^Version: *//p' system-updater.spec)
[ "$version" = "$spec_version" ] || {
    echo "Cargo.toml says $version but system-updater.spec says $spec_version" >&2
    exit 1
}
# Keep compiled dependencies between builds. Only the first build is slow.
export CARGO_TARGET_DIR="$top/cargo"
mkdir -p "$top/SOURCES"
# Finished packages in releases/ are not part of the source.
git ls-files -z -- ':!releases' | tar --null --files-from=- --transform "s,^,system-updater-$version/," \
    -czf "$top/SOURCES/system-updater-$version.tar.gz"
rpmbuild -bb --define "_topdir $top" --define "_rpmdir $top" \
    --define "_buildhost localhost" \
    --define "_build_name_fmt %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm" system-updater.spec
ls "$top"/*.rpm
