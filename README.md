# Memlens `=^.^=`

Memlens is a Rust terminal monitor for macOS. Track memory pressure, inspect a process and its children, and see which processes have swapped or compressed dirty memory.

It refreshes every second by default and has five tabs:

- `Main`: general memory stats, generic recommendations, and live graphs for pressure, used, compressed, wired, and purgeable memory
- `Processes`: normal OS parent-child process tree
- `Swap`: processes ordered by swapped/compressed dirty memory from `footprint`
- `Purge`: run `purge` and watch reclaimable/purgeable/pressure effects live
- `Details`: RSS details for the selected process

## Memory Model

Process memory intentionally sticks to RSS.

That keeps the process table close to tools like `htop` and `btop`: each process row shows its own resident memory, and the tree total shows the parent plus descendants. This avoids mixing RSS, private memory, purgeable memory, and physical footprint into one number.

The process tree is built from `ps` output:

- `pid`
- `ppid`
- `rss`
- `comm`

If `ps` is unavailable, `sysinfo` is used as a fallback.

The tree starts collapsed to keep refreshes cheap and reduce row movement. Selection is tracked by PID, so a refresh or resort keeps the same process highlighted when that PID still exists. Zero-RSS trees are hidden from the process table because they do not explain current resident memory use.

System memory rows and graphs use macOS page counters:

- `memory_pressure` for the pressure/free percentage when available
- `vm_stat` for free, active, inactive, speculative, purgeable, wired, compressed, swapins, and swapouts
- `sysctl -n hw.memsize` for total memory when available
- `footprint --swapped -f bytes` for per-process swapped/compressed dirty memory scans

Why this shape:

- macOS `ps` documents `rss` as resident-set memory in 1024-byte units.
- Apple's memory guide points to `vm_stat` for high-level virtual-memory statistics.
- `htop` documents `RES`/`M_RESIDENT` as resident set size and `%MEM` as based on resident memory.

Recommendations are intentionally generic:

- memory pressure warnings come from the current pressure/free percentage
- compressed, wired, and reclaimable warnings come from page-counter percentages
- process recommendations are the largest RSS trees, not classifier guesses about app families

The `Swap` tab is intentionally separate from the normal one-second refresh because `footprint` is more expensive than `ps` or `vm_stat`. Entering the tab starts an initial background scan with a loading status, `s` rescans manually, and the tab refreshes periodically while it remains active. Rows include a short app name plus the full process path. Non-root scans are limited to processes owned by the current user; run the tool with elevated privileges if you need system-owned processes included.

## Purge

The `Purge` tab runs the macOS `purge` command when you press `p`.

The graph continues refreshing so you can see whether reclaimable, purgeable, used, or pressure-free values actually changed. The command may fail if `purge` is unavailable or blocked by the current environment.

## Install with Homebrew

Homebrew builds Memlens from source on macOS.

```sh
brew install marianposaceanu/tap/memlens
memlens
```

Press `q` to quit. Use `memlens --interval 2` for a two-second refresh interval.

## Build with Cargo

From the repository root on macOS, install the command with Cargo.

```sh
cargo install --locked --path .
memlens
```

To run from source during development:

```sh
cargo run -- --interval 1
```

Lower refresh intervals are allowed down to `0.1` seconds:

```sh
cargo run -- --interval 0.1
```

Press `q` to quit.

Use `Tab`, `Left`, and `Right` to switch tabs. In `Processes`, use `j`/`k` to move, `Enter` to open details, and `Space` to expand/collapse parent rows. In `Swap`, press `s` to rescan.

## Learn The Rust Pieces

This repo is meant to stay readable for a Ruby developer learning Rust:

- `struct` with typed fields instead of a Ruby object with ad hoc instance variables
- `impl` blocks instead of a class full of `def` methods
- `Option<T>` instead of `nil`
- `Result<T, E>` instead of raising for every recoverable failure
- `Vec<T>` instead of a heterogeneous array
- compile-time checks for field names, method signatures, and ownership

The data collectors live in `src/data/`. The app handles input and refreshes in `src/app.rs`, and `src/ui.rs` draws the terminal interface.

## Development

```sh
cargo test
cargo build
```

To run a Cargo command and remove `target/` afterward:

```sh
bin/cargo-clean-after test
bin/cargo-clean-after build
```

Use plain `cargo` commands while iterating if you want faster incremental rebuilds.

## Requirements

- macOS
- Built-in macOS tools: `ps`, `memory_pressure`, `vm_stat`, `footprint`, `purge`, and `sysctl -n hw.memsize`
- Rust toolchain

## License

MIT
