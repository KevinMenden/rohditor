---
name: rohditor-codebase-health
description: Review the rohditor codebase for maintainability improvements (shallow modules, oversized or complex functions, missing docstrings, layering and clean-code problems) and report ranked, concrete findings as one GitHub issue. Use for the weekly codebase review or when asked where the code could be improved.
---

# Rohditor codebase health review

Find the few refactors that would make the code easiest to understand and change, and report
them as concrete, ranked findings. This is a **read-only review**: do not edit code, labels,
or other issues. The only write is one new GitHub issue (see "Output").

The deep-module vocabulary and the deletion test below are adapted from Matt Pocock's
`improve-codebase-architecture` skill
(<https://github.com/mattpocock/skills>, MIT License, Copyright (c) 2026 Matt Pocock),
reworked for an unattended weekly run on this Rust workspace and extended with function-size,
docstring and clean-code lenses.

Read `AGENTS.md` first. It is the source of truth for layering, placement rules and what the
project values (small modules, clear crate homes, comments where reasoning is non-obvious).
Then read `GLOSSARY.md`, the glossary of project terms.

## Vocabulary

Use these terms consistently so findings are unambiguous.

- **Module**: anything with an interface and an implementation: a function, a type, a file,
  a crate.
- **Interface**: everything a caller must know to use a module: signature, invariants,
  ordering, error cases, performance expectations.
- **Depth**: how much behaviour sits behind a small interface. A *deep* module hides a lot
  behind little; a *shallow* module has an interface about as complex as its body.
- **Seam**: a place where behaviour can be swapped or observed without editing the caller
  (a trait, a function parameter, a crate boundary). A good seam makes tests cheap.
- **Leverage**: how many callers benefit from the module's depth. **Locality**: how much of a
  change stays inside one module.
- **Deletion test**: imagine deleting the module. If its complexity reappears in many callers,
  it was earning its keep. If the complexity just moves to one caller (or vanishes), the module
  was shallow or pass-through.

## 1. Choose the scope

A full-repo review is too broad to be concrete. Pick **3 to 5 areas** (a crate, or a directory
inside a big crate) per run:

1. Hot spots: `git log --since="30 days ago" --name-only --pretty=format: | sort | uniq -c | sort -rn | head -30`.
   Recently churned code is where clarity pays off soonest.
2. Size outliers: `find crates apps -name '*.rs' -not -path '*/vendor/*' | xargs wc -l | sort -rn | head -20`.
3. One area that has not been the subject of an earlier review (check the earlier "Code health
   review" issues, open and closed, and avoid repeating their scope).

Skip `apps/desktop/vendor`, generated code, and test data. Test files only matter for the
"hard to test" lens below.

## 2. Look through these lenses

For each chosen area, read the code, not just the stats. Every finding must name a specific
file and function or type that you actually read.

### A. Module depth and structure
- Shallow modules: wrappers that only forward, types whose fields are all `pub` and mutated
  from everywhere, traits with a single implementation and no second caller in sight
  (AGENTS.md: no abstractions for single-use code, no speculative pluggability).
- Pass-through layers and the deletion test.
- One concept scattered across several files or crates, so that understanding it needs a
  tour of the codebase (poor locality).
- Files that mix unrelated responsibilities, or that are long enough to deserve a folder of
  submodules (look at anything over roughly 800 lines and ask whether it has one job).
- A public interface that leaks internals: callers must know evaluation order, remember to
  call two functions together, or pass loosely related parameters that always travel together
  (candidate for a small struct).

### B. Function size and complexity
- Functions over roughly 60 lines, or with deep nesting, many early-return branches, or
  several loops doing different jobs. Say which sub-steps could become named functions.
- More than about 5 parameters, or several `bool` flags. Suggest a parameters struct or enum.
- Cheap objective signals you may run (the output is a lead, not a verdict; read the code):
  `cargo clippy --workspace --exclude gpui_renderer_wgpu --no-deps --locked -- -W clippy::too_many_lines -W clippy::cognitive_complexity -W clippy::too_many_arguments -W clippy::fn_params_excessive_bools`.
  Do not commit lint changes; this is only to find candidates.
- Duplicated logic (the same loop or index arithmetic written two or three times) that has a
  natural home as one function.
- A function that is hard to unit test because it mixes pure computation with IO, threads,
  or GPU/UI state.

### C. Docstrings and comments
- Public items in lower crates (`crates/*`) without `///` docs, especially where the contract
  is non-obvious: units, color space or image state (sensor mosaic, linear RGB, display RGB),
  coordinate conventions, valid ranges, what `None` or an error means, cancellation behaviour.
- Docstrings that only restate the function name, or that no longer match the code.
- Non-obvious code (magic constants, index arithmetic, numerical tricks, ordering
  requirements) with no comment explaining *why*.
- Do not ask for docs on trivial getters or self-evident items. Prioritise by how hard the
  contract is to infer from the code.

### D. Architecture and rules from AGENTS.md
- Layering: a lower crate reaching up (`scripts/check.sh` catches Cargo-level violations, so
  look for subtler ones: toolkit types in engine APIs, editing math living in `apps/*`,
  scheduling, caching, undo or persistence logic in a UI instead of `crates/engine`).
- Editing math that is not a pure function over `EditRecipe`.
- Typed image states mixed or erased into plain buffers; unchecked width/height/stride
  arithmetic; `as` casts that can truncate; `unwrap` or indexing on user data in decoder,
  catalog or sidecar code.
- CPU and GPU implementations of the same stage drifting apart without a shared test.

### E. General clean-code practices
- Unclear names, boolean parameters at call sites, stringly-typed values that want an enum.
- Error handling: swallowed errors, `unwrap` on fallible IO, error types that lose context.
- Dead code, stale `TODO`s, commented-out code, feature flags nothing sets.
- Inconsistent patterns for the same job across crates (two ways to do cancellation, two
  ways to report progress); suggest converging on the better one.
- Drift from `GLOSSARY.md`: a name, doc comment or UI string that uses a term the glossary
  rejects ("Avoid"), or one word for two glossary concepts (e.g. "profile", "reference",
  "preview" unqualified), or a concept missing from the glossary that several places now name
  differently. Report it with the glossary term to converge on, or the glossary entry to add.
- Tests that only exercise symmetric inputs (see the asymmetric-test rule in AGENTS.md) in
  code where a transposed or flipped bug would hide.

Do not report formatting or lint issues that `./scripts/check.sh` already enforces. Do not
suggest backwards-compatibility shims or new documentation files; the project is pre-release
and breaking changes are fine.

## 3. Filter

Keep only findings you would defend to the maintainer:

- You read the code and can name the file and function.
- You can say what gets better (what a reader or a future change no longer has to know) and
  what it costs.
- It is not already tracked. Search open issues (`gh api -X GET search/issues -f q='repo:KevinMenden/rohditor is:issue <keywords>'`)
  and earlier "Code health review" issues, and open PRs. If a finding is already tracked, drop
  it. If an earlier review's finding is still open and untouched, list it in one line under
  "Carried over" instead of rewriting it.
- It does not conflict with an in-flight PR on the same files. If it does, say so in the
  finding instead of dropping it.
- It is a real improvement, not taste. Prefer fewer, sharper findings. **At most 10.** If the
  code in scope is in good shape, say so and report fewer. An empty week is a fine result.

## 4. Rank

Rank by (maintainability gain) × (how often the area changes) ÷ (effort and risk). Put
findings that unblock planned work (see the open epics) first. Give each a size:

- **S**: one focused PR, a few files, no behaviour change.
- **M**: one reviewable PR touching one crate or module tree.
- **L**: too big for one PR; say how to slice it and which slice goes first.

## Output

Create **one** GitHub issue in `KevinMenden/rohditor` titled `Code health review YYYY-MM-DD`.
Use the label `quality` only if it exists. Do not assign anyone. Use this structure, and make
each finding self-contained so the triage routine can split it into its own issue or an
implementer can pick it up directly:

```
Automated weekly review (skill: `.agents/skills/rohditor-codebase-health`).
Scope this week: <areas reviewed, and why>.

## Findings (ranked)

### 1. <short imperative title> (size S|M|L)
**Where:** `path/to/file.rs`, `function_or_type`
**Lens:** depth | function size | docs | architecture | clean code
**Problem:** what is wrong, and what a reader or change has to know today because of it.
**Suggested change:** the concrete refactor (e.g. "extract `x` and `y` from `render_tile` into
private functions; move `Foo` to `crates/bar/src/foo.rs`").
**Acceptance:** how a reviewer can tell it is done (behaviour unchanged, tests that must still
pass, new tests to add, which `check.sh` rules apply).
**Related:** open issues or PRs touching the same code, if any.

### 2. ...

## Carried over
- #NNN <title>: still open, not repeated here.

## Looked at, no findings
- <areas in scope that were in good shape, one line each>
```

Rules for the issue:
- Findings are refactors with unchanged behaviour unless you found a real bug. Put bugs first
  and mark them **bug**, with a failing input or scenario.
- Do not paste large code excerpts; point to file and function.
- If you verified a claim by running something (a lint, a `grep`, a build), say which.
- Final report: the issue link and a one-line count of findings. If there were none, say so
  and do not create an empty issue.
