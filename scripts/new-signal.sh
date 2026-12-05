#!/usr/bin/env bash
set -euo pipefail
name=$1
if ! [[ $name =~ ^[a-z0-9][a-z0-9_]{0,47}$ ]]; then
    echo "Use 1 to 48 lowercase letters, digits, or underscores, starting with a letter or digit." >&2
    exit 1
fi
type=$(printf '%s\n' "$name" | awk -F_ '{
    for (i=1; i<=NF; i++) printf "%s", toupper(substr($i,1,1)) substr($i,2)
}')
case $type in Self|[0-9]*) type="S$type" ;; esac
dir="signals/$name"
mkdir "$dir"
mkdir "$dir/src"
for file in Cargo.toml src/lib.rs src/lib_tests.rs; do
    sed -e "s/__NAME__/$name/g" -e "s/__TYPE__/$type/g" "templates/signal/$file" > "$dir/$file"
done
cargo update --workspace --quiet
rustfmt --edition 2024 "$dir/src/lib.rs" "$dir/src/lib_tests.rs"
echo "Made $dir. Test it with just test"
