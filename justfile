# Strategies for the Bullet bot, built into WASM components a bot runs as plugins.
# `just` lists the recipes.

default:
    @just --list

# Every strategy (or the named ones) to dist/<name>.wasm, with its sha256.
build *names:
    scripts/build.sh {{names}}

# Native tests: the SDK, the examples, the built-ins and their parity replay.
test:
    cargo test --locked --workspace

# A new strategy in strategies/<name>/, from templates/strategy.
new name:
    scripts/new-strategy.sh {{name}}

# A new signal in signals/<name>/, from templates/signal.
new-signal name:
    #!/usr/bin/env bash
    set -euo pipefail
    name={{quote(name)}}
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
    cargo fmt -p "bb-signal-$name"
    echo "Made $dir. Test it with cargo test -p bb-signal-$name"

# Clippy over everything, warnings as errors.
lint:
    cargo clippy --locked --workspace --all-targets -- -D warnings

fmt:
    cargo fmt --all

# What CI runs: format check, lint, tests, build.
ci:
    cargo fmt --all --check
    just lint
    just test
    just build
