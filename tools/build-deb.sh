#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

version="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "tequila-cli"))')"
architecture="$(dpkg --print-architecture)"
debian_version="${version}-1"
output_dir="${1:-$repo_root/dist}"
output_path="$output_dir/tequila_${debian_version}_${architecture}.deb"
build_dir="$(mktemp -d)"
trap 'rm -rf "$build_dir"' EXIT

cargo build --release -p tequila-cli

package_root="$build_dir/package"
mkdir -p "$package_root/DEBIAN" "$package_root/usr/bin" "$package_root/usr/share/doc/tequila" "$build_dir/debian"
install -m 0755 target/release/tequila "$package_root/usr/bin/tequila"
strip --strip-unneeded "$package_root/usr/bin/tequila"
install -m 0644 README.md "$package_root/usr/share/doc/tequila/README.md"

cat > "$build_dir/debian/control" <<'EOF'
Source: tequila
Section: utils
Priority: optional
Maintainer: Rodney Huffaker <rod.huffaker@gmail.com>
Standards-Version: 4.6.2

Package: tequila
Architecture: any
Description: Windows compatibility runtime written in Rust
 Tequila runs Windows PE applications using its own Windows ABI and runtime.
EOF

depends="$(cd "$build_dir" && dpkg-shlibdeps -O -e "$package_root/usr/bin/tequila" | sed -n 's/^shlibs:Depends=//p')"
if [[ -z "$depends" ]]; then
    echo "Could not determine shared-library dependencies" >&2
    exit 1
fi

cat > "$package_root/DEBIAN/control" <<EOF
Package: tequila
Version: $debian_version
Section: utils
Priority: optional
Architecture: $architecture
Maintainer: Rodney Huffaker <rod.huffaker@gmail.com>
Depends: $depends
Homepage: https://github.com/rodhuffaker/Tequila
Description: Windows compatibility runtime written in Rust
 Tequila runs Windows PE applications using its own Windows ABI and runtime.
EOF

mkdir -p "$output_dir"
dpkg-deb --root-owner-group --build "$package_root" "$output_path"
printf 'Created %s\n' "$output_path"
