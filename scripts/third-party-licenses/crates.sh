#!/usr/bin/env bash
# Print the license texts of an app's Rust crates as JSON: [{ name, text, crates: [{ name, version,
# repository }] }], where `name` is the license.
#
# Usage: scripts/third-party-licenses/crates.sh <arguments of `cargo about generate`>
#
# When cargo-about doesn't recognize the license file of a crate, or there is none, it uses a
# template with the line "Copyright (c) <year> <copyright holders>". This uses the crate's own files
# instead, and without any leaves out that line, which says nothing.
set -euo pipefail

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cargo about generate --locked --fail --format json "$@" >"$work/about.json"

# On Windows, cargo reports `C:\...`, and Git Bash's tools want `C:/...`.
jq '
    [.licenses[] | {
        name,
        text,
        template: (.text | test("Copyright \\(c\\) <year> <(owner|copyright holders)>")),
        crates: [.used_by[].crate | {
            name, version, repository,
            directory: (.manifest_path | gsub("\\\\"; "/") | rtrimstr("/Cargo.toml"))
        }]
    }]' "$work/about.json" >"$work/entries.json"

# The crates' own files, as { directory, text } each.
jq -r '.[] | select(.template) | .crates[].directory' "$work/entries.json" | tr -d '\r' | sort -u \
    | while IFS= read -r directory; do
        find "$directory" -maxdepth 1 -type f \( -iname 'licen[sc]e*' -o -iname 'copying*' \) \
            | sort | while IFS= read -r file; do
                cat "$file"
                printf '\n\n'
            done | jq -Rs --arg directory "$directory" 'select(. != "") | { $directory, text: . }'
    done >"$work/own.json"

jq --slurpfile own "$work/own.json" '
    ($own | map({ key: .directory, value: .text }) | from_entries) as $own
    | [.[]
        | if .template then
            (.crates[] | select($own[.directory]) | { crates: [.], text: $own[.directory] })
                + { name },
            (.crates |= map(select($own[.directory] | not))
                | .text |= sub("Copyright \\(c\\) <year> <(owner|copyright holders)>\\.? *\n*"; ""))
          else . end
        | select(.crates != [])
        | { name, text, crates: (.crates | map(del(.directory))) }]' "$work/entries.json"
