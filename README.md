# epubview

Minimalist, high-performance terminal EPUB reader written in Rust, available as both `epv` and `epubview`.

## Features

- **Dual Rendering Engines**
  - **Graphics mode (macOS)**: Native Core Text typography with subpixel positioning, font selection, two-column spreads, embedded image rendering, and Kitty graphics protocol output (POSIX shared memory, temp file, or direct transfer).
  - **Text mode (cross-terminal)**: Fast diff-based cell renderer with synchronized updates (`?2026h/l`), OSC 10/11 palette adaptation, and automatic fallback on text-only terminals.
- **Paged & Smooth Scroll Modes**: Instant switching (`m`) while preserving the exact reading anchor across layout changes and resizes.
- **Typography & CJK Support**: Kinsoku line-breaking rules, full/half-width handling, configurable measure, line height, paragraph spacing, justification, and auto/single/double column spreads.
- **Navigation & Annotations**: Table of contents sidebar, text selection with mouse drag, 4-color highlights, notes with margin indicators, automatic relocation across revised EPUBs, and Markdown export.
- **Fast Startup & Low Latency**: Lazy chapter loading, background neighbor prefetching, cached layouts, and zero-allocation hot paths.

## Installation

Requires Rust (edition 2024). Installing builds and exposes both `epv` (short CLI) and `epubview` (full alias):

```sh
cargo install --path .
```

Or build release binaries directly:

```sh
cargo build --release
./target/release/epv <file.epub>
```

## Usage

Both `epv` and `epubview` accept identical arguments:

```sh
epv <file.epub>               # Open an EPUB file
epv                           # Resume the last opened book
epv --gfx <file.epub>         # Force Kitty graphics renderer
epv --text <file.epub>        # Force pure text renderer
epv --export <file.epub>      # Export book annotations as Markdown to stdout
epv --probe                   # Probe terminal capabilities and palette
epv --probe-gfx               # Probe Kitty graphics protocol support
```

### CLI Options

| Flag | Description |
| --- | --- |
| `--gfx` / `--text` | Force graphics or text rendering mode for this session |
| `--font <family>` | Override font family in graphics mode |
| `--line-height <float>` | Override line height multiplier in graphics mode |
| `--transparent` | Use transparent background in graphics mode |
| `--chapter <index>` | Open directly at a 0-based chapter index |
| `--gfx-medium <shm\|temp\|direct>` | Select Kitty graphics transfer medium |
| `--ambiguous-width <auto\|narrow\|wide>` | Control East Asian ambiguous character width in text mode |
| `--export` | Print Markdown annotations for `<file.epub>` to stdout |
| `--probe` / `--probe-gfx` | Inspect terminal and Kitty graphics capabilities |
| `-h`, `--help` | Print concise usage summary |

## Keybindings

### Reading & Navigation

| Key | Action |
| --- | --- |
| `Space`, `Right`, `l`, `j`, `Down`, `PgDn` | Next page (Paged) / scroll down (Scroll) |
| `Shift+Space`, `Left`, `h`, `k`, `Up`, `b`, `PgUp` | Previous page (Paged) / scroll up (Scroll) |
| `Ctrl+d` / `Ctrl+u` | Half-page down / up (Scroll mode) |
| `{` / `}` | Previous / next chapter |
| `g` / `Home`, `G` / `End` | Jump to chapter start / end |
| `m` | Toggle Paged / Scroll reading mode |
| `Ctrl+l` | Force full screen redraw |
| `q` | Quit |

### Panels & Preferences

| Key | Action |
| --- | --- |
| `Tab` or `t` | Toggle Table of Contents sidebar |
| `i` | Toggle Annotations sidebar |
| `[` / `]` | Switch between Contents and Notes tabs |
| `,` or `s` | Open Preferences panel |
| `?` | Toggle compact help card |

### Selection & Annotations

| Input | Action |
| --- | --- |
| Mouse drag | Select text (auto-copy configurable in Preferences) |
| `a` | Highlight current selection |
| `n` | Add or edit note on selection / highlight |
| `1`–`4` | Change highlight color in popover |
| `y` | Copy selection or highlighted excerpt |
| `d` | Delete highlight (or confirm delete in Notes list) |
| `e` | Export annotations to Markdown file (in Notes panel) |
| `Esc` | Dismiss selection, popover, or panel |

## State & Environment Variables

Reading progress, preferences, and annotations are stored under `~/.local/state/epubview` (or `$XDG_STATE_HOME/epubview`).

| Variable | Description |
| --- | --- |
| `EPUBVIEW_STATE_DIR` | Override state directory (`state.json`, `settings.json`, `annotations/`) |
| `EPUBVIEW_EXPORT_DIR` | Override directory used when exporting annotations in-app (defaults to `~/Downloads`) |
| `EPUBVIEW_PERF_LOG` | Write per-frame and startup timing metrics to the given file path |

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```
