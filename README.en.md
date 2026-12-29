<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/icon-dark.svg">
    <img src="docs/assets/icon.svg" width="88" alt="epubview icon">
  </picture>
</p>

<h1 align="center">epubview</h1>

<p align="center">Rust · Book-Grade Typesetting · macOS / Linux</p>

<h3 align="center">Read quietly, inside your terminal.</h3>

<p align="center">
  <a href="https://epubview.kumi.im/"><b>Website &amp; Live Preview</b></a>
  &nbsp;·&nbsp;
  <a href="#quick-start">Quick Start</a>
  &nbsp;·&nbsp;
  <code>cargo install --git https://github.com/Umupa/epubview</code>
</p>

<p align="center">
  A lightweight terminal EPUB reader built in Rust.<br>
  Renders real proportional typography in macOS terminals with Kitty graphics support (Ghostty, Kitty);<br>
  automatically falls back to text mode on Linux and other terminals with the same features.
</p>

<p align="center">
  <img src="docs/assets/demo.gif" width="100%" alt="Reading Lu Xun's Wild Grass in epv: page turning, highlights, font switching, theme transitions, full-book search, and footnotes">
</p>

<p align="center">
  <sub>Want to try it before installing? Flip through a live preview at <a href="https://epubview.kumi.im/"><b>epubview.kumi.im</b></a>.</sub>
</p>

## Quick Start

Requires [Rust](https://rustup.rs). Installing provides both `epv` and `epubview`:

```sh
cargo install --git https://github.com/Umupa/epubview
epv book.epub
```

- **Pick up where you left off** — Run `epv` with no arguments to reopen your last book; press `B` while reading to switch books on your shelf.
- **Sample book** — Need an EPUB handy? Try [<em>Wild Grass</em> (《野草》)](https://github.com/Umupa/epubview/raw/main/docs/assets/yecao.epub).
- **Settings & help** — Press `?` anytime for shortcuts, or `,` to adjust text size, line height, page width, paragraph spacing, indentation, and English/Chinese UI.

## Features

<table>
  <tr>
    <td colspan="3" valign="top">
      <h3>Reading with your agent</h3>
      <p>Read side by side with an agent in the next split, keeping questions grounded in the exact passage in front of you. Even in graphics mode, <code>epubview</code> mirrors the visible page into the terminal cells as concealed text, so <b>Claude Code</b>, <b>Codex</b>, <b>Pi</b>, or any pane-capture tool (<code>rex capture</code>, <code>kitty @ get-text</code>) can read the current page directly without copy-pasting.</p>
      <img src="docs/assets/agent.webp" width="100%" alt="epv reading in the left pane while a coding agent in the right split captures the current page and answers questions">
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <h3>Typeset Pages &amp; Four Themes</h3>
      <p>Proportional fonts (20pt / 1.8× line height), full justification, and superscript footnotes. Auto two-column spread on wide windows; press <code>m</code> for paged/scroll and <code>c</code> for White, Sepia, Green, or Dark, restoring terminal colors on exit.</p>
      <img src="docs/assets/themes.png" width="100%" alt="The same page rendered across White, Sepia, Green, and Dark themes">
    </td>
    <td width="33%" valign="top">
      <h3>WYSIWYG Open-Source Fonts</h3>
      <p>Press <code>T</code> to preview every font in its own typeface. Download <b>Source Han Serif</b>, <b>LXGW WenKai</b>, <b>LXGW Neo ZhiSong</b>, or <b>Zhuque Fangsong</b> on demand — SHA-256 verified and stored locally without touching system fonts.</p>
      <img src="docs/assets/fonts.png" width="100%" alt="Font picker opened with T, rendering each font in its own typeface with on-demand downloads">
    </td>
    <td width="33%" valign="top">
      <h3>Highlights, Notes &amp; Export</h3>
      <p>Drag with the mouse or press <code>v</code> to select sentence by sentence. Highlight in 4 colors (<code>1</code>–<code>4</code>), cycle styles (<code>s</code>: marker, wave, line), write notes (<code>n</code>), undo (<code>u</code>), and press <code>i</code> then <code>e</code> to export Markdown.</p>
      <img src="docs/assets/help.png" width="100%" alt="Keyboard shortcuts overlay opened with ?">
    </td>
  </tr>
</table>

<details>
<summary><b>Keyboard Shortcuts</b></summary>

<br>

| Category | Keys | Action |
| :--- | :--- | :--- |
| **Navigation** | `Space` / `→`, `b` / `←` | Next page, previous page |
| | `j` / `k` | Scroll down, up |
| | `{` / `}`, `g` / `G` | Previous / next chapter, chapter start / end |
| | `o` / `O`, `:` | Jump back / forward, go to percent |
| **Find & Shelf** | `/`, `n` / `N` | Full-book search, next / previous match |
| | `Tab`, `i`, `B` | Table of contents, notes (`e` to export Markdown), book shelf |
| | `f` / `F`, `Enter` | Focus and open links or footnotes |
| **Annotations** | `v`, `j` / `k`, `J` / `K` | Select sentences, move, grow / shrink selection |
| | `1` – `4`, `s` | Highlight (4 colors), cycle style (marker / wave / line) |
| | `n`, `y`, `d` / `u` | Write note, copy, delete / undo |
| **Appearance** | `+` / `-`, `<` / `>` | Text size (graphics), page width |
| | `T`, `c`, `m` | Fonts (graphics), theme, paged or scroll |
| | `,`, `?`, `q` | Settings, help, dismiss or quit |

</details>

<details>
<summary><b>CLI Options &amp; Local Data</b></summary>

<br>

```sh
epv                                    # Resume last opened book
epv --export book.epub > notes.md      # Export highlights & notes to Markdown
epv --probe                            # Inspect terminal & graphics capabilities
epv --gfx book.epub                    # Force graphics mode (--text for text mode)
epv --font "Georgia" --line-height 1.8 book.epub
epv --chapter 2 book.epub              # Jump to 0-based chapter index
epv --transparent book.epub            # Keep terminal background transparent (graphics)
epv --ambiguous-width=auto|narrow|wide # Override ambiguous Unicode character width
```

- **Local-first**: Reading progress, settings, and annotations live in `~/.local/state/epubview` (override with `EPUBVIEW_STATE_DIR` or `XDG_STATE_HOME`). Fully offline with zero telemetry, and your EPUB files are never modified; the network is only used when you explicitly download a font.
- **Export directory**: In-app Markdown exports go to `~/Downloads` by default (override with `EPUBVIEW_EXPORT_DIR`).
- **Edition-resilient highlights**: Replacing an EPUB with an updated edition automatically re-anchors highlights by content; unmatched passages remain safely dimmed in your notes list.

</details>

<p align="center">
  <sub>Offline, zero telemetry, never modifies your EPUB files. · <a href="https://epubview.kumi.im/">Website</a> · <a href="README.md">简体中文</a> · <a href="LICENSE">MIT</a></sub>
</p>
