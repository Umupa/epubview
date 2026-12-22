# epubview

Minimalist, high-performance terminal EPUB reader written in Rust, available as both `epv` and `epubview`.

## Features

- **Dual Rendering Engines**
  - **Graphics mode (macOS)**: Native Core Text typography with subpixel positioning, font selection, two-column spreads, embedded image rendering, and Kitty graphics protocol output (POSIX shared memory, temp file, or direct transfer).
  - **Text mode (cross-terminal)**: Fast diff-based cell renderer with synchronized updates (`?2026h/l`), OSC 10/11 palette adaptation, and automatic fallback on text-only terminals.
- **Paged & Smooth Scroll Modes**: Instant switching (`m`) while preserving the exact reading anchor across layout changes and resizes.
- **Typography & CJK Support**: Kinsoku line-breaking rules, full/half-width handling, configurable measure, line height, paragraph spacing, justification, and auto/single/double column spreads.
- **Navigation & Annotations**: Whole-book search, jump history, footnotes that open in place, a bookshelf, mouse or keyboard selection, highlights in 4 colors and 3 styles, notes, automatic relocation across revised EPUBs, and Markdown export.
- **Themes**: White, sepia, green and dark pages, matched to the terminal by default and restored on exit.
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

Press `?` in the app for the same list.

### Moving

| Key | Action |
| --- | --- |
| `Space`, `→`, `l`, `PgDn` / `←`, `h`, `b`, `PgUp` | Next / previous page |
| `j` / `k` | Down / up one line when scrolling, one page otherwise |
| `Ctrl+d` / `Ctrl+u` | Half a page when scrolling |
| `{` / `}` | Previous / next chapter |
| `g` / `G` | Chapter start / end |
| `o` / `O` | Back / forward through jumps (`Backspace` also goes back) |
| `:` | Go to a percentage |

### Finding

| Key | Action |
| --- | --- |
| `/` | Search the whole book, results update as you type |
| `n` / `N` | Next / previous match, `Esc` ends the search |
| `Tab` | Contents (`[` `]` switches between contents and notes) |
| `i` | Notes |
| `B` | Books: recently read, then other EPUBs in the same folders |
| `f` / `F`, `Enter` | Pick a link on the page and open it; note markers open in place |

### Highlights and notes

Select with the mouse, or press `v` to select the first sentence on the page.

| Key | Action |
| --- | --- |
| `j` / `k` | Move to the next / previous sentence |
| `J` / `K` | Grow / shrink by a sentence |
| `h` / `l`, `H` / `L` | Move the end / start by a clause |
| `p` | Take the whole paragraph |
| `1`–`4` | Highlight in a color, `a` reuses the last one |
| `s` | Switch between marker, wave and line |
| `n` | Write a note (`Enter` or `Esc` saves, `Ctrl+c` discards) |
| `y` | Copy |
| `d` / `u` | Delete / undo |

The same keys work in the notes list, plus `e` to export Markdown.

### Look

| Key | Action |
| --- | --- |
| `+` / `-` | Text size (graphics mode) |
| `<` / `>` | Page width |
| `T` | Fonts: installed ones, plus free ones to download |
| `c` | Theme: Auto, White, Sepia, Green, Dark, Terminal |
| `m` | Pages or scroll |
| `,` | Settings |
| `q` | Close what is open, then quit |

## Fonts

`T` lists the usable fonts, each shown in its own face. Source Han Serif, LXGW WenKai, LXGW Neo ZhiSong and Zhuque Fangsong are offered for download when missing. They are open licensed (OFL or IPA), fetched over HTTPS only when chosen, checked against a pinned SHA-256, and kept in `fonts/` inside the state directory; nothing is installed system-wide.

## Language

The interface is in Chinese or English. It follows the system and can be changed in Settings. Punctuation shortcuts also work while a Chinese input method is active, for example `？` for help. Letter shortcuts need the input method in English mode.

## Page Defaults

The default page follows WeRead's reader: PingFang at 20, line height 1.8, a measure of whole characters, justified text, and its white and dark page colors. Settings from version 1 are moved to these defaults once; the old file stays next to it as `settings.v1.json`.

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
