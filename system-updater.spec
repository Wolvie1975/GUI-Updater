%global app_id io.github.Wolvie1975.SystemUpdater
# Built for one computer, so there is no separate debug package.
%global debug_package %{nil}

Name:           system-updater
Version:        0.1.0
Release:        1%{?dist}
Summary:        Upgrade every package with one button
# No license has been chosen yet. Choose one before sharing this package.
License:        LicenseRef-Not-Chosen
URL:            https://github.com/Wolvie1975/GUI-Updater
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  desktop-file-utils
BuildRequires:  appstream
BuildRequires:  pkgconfig(gtk4) >= 4.14
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
# 5.4.7 fixes CVE-2026-111253.
Requires:       dnf5daemon-server >= 5.4.7
# Says whether a restart is needed.
Requires:       dnf5-command(needs-restarting)
Requires:       hicolor-icon-theme
Requires:       polkit

%description
One button upgrades every RPM package on a Fedora system and shows progress
from start to finish.

%prep
%autosetup

%build
# Fetches the crates in Cargo.lock, so building needs a network connection.
# Rust records source paths in the program. Leave out the builder's home folder.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/builder"
cargo build --release --locked --bin system-updater

%install
install -Dpm755 "${CARGO_TARGET_DIR:-target}"/release/system-updater %{buildroot}%{_bindir}/system-updater
install -Dpm644 data/%{app_id}.desktop -t %{buildroot}%{_datadir}/applications
install -Dpm644 data/%{app_id}.svg -t %{buildroot}%{_datadir}/icons/hicolor/scalable/apps
install -Dpm644 data/%{app_id}.metainfo.xml -t %{buildroot}%{_metainfodir}

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
appstreamcli validate --no-net %{buildroot}%{_metainfodir}/%{app_id}.metainfo.xml

%files
%{_bindir}/system-updater
%{_datadir}/applications/%{app_id}.desktop
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_metainfodir}/%{app_id}.metainfo.xml

%changelog
* Wed Dec 23 2026 System Updater - 0.1.0-1
- First package
