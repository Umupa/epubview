<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/icon-dark.svg">
    <img src="docs/assets/icon.svg" width="88" alt="epubview 图标">
  </picture>
</p>

<h1 align="center">epubview</h1>

<p align="center">Rust · 真字体排版 · macOS / Linux</p>

<h3 align="center">在终端里，安静地读一本书。</h3>

<p align="center">
  <a href="https://epubview.kumi.im/"><b>官网与交互演示</b></a>
  &nbsp;·&nbsp;
  <a href="#快速开始">安装与使用</a>
  &nbsp;·&nbsp;
  <code>cargo install --git https://github.com/Umupa/epubview</code>
</p>

<p align="center">
  基于 Rust 构建的轻量级终端 EPUB 阅读器。<br>
  在 macOS 的 Ghostty、Kitty 等支持 Kitty 图形协议的终端中呈现真正的书籍排版；<br>
  其他终端与 Linux 自动退回文字模式，功能一样，字体跟着终端走。
</p>

<p align="center">
  <img src="docs/assets/demo.gif" width="100%" alt="在终端里使用 epv 阅读鲁迅《野草》：翻页、划线、换字体、换底色、全书搜索与注释预览">
</p>

<p align="center">
  <sub>不想先装？直接去 <a href="https://epubview.kumi.im/"><b>epubview.kumi.im</b></a> 在浏览器里翻两页《野草》。</sub>
</p>

## 快速开始

需要先安装 [Rust](https://rustup.rs)。安装后会同时提供短命令 `epv` 与 `epubview`：

```sh
cargo install --git https://github.com/Umupa/epubview
epv 书.epub
```

- **接着上次读**　直接运行 `epv`（不带参数）即可回到上次读到一半的书；阅读中按 `B` 切换书架。
- **试读样例**　手边暂时没有 EPUB，可以先下载这本[《野草》](https://github.com/Umupa/epubview/raw/main/docs/assets/yecao.epub)试试。
- **设置与帮助**　随时按 `?` 查看按键，按 `,` 调整字号、行高、页宽、段距、首行缩进与中英界面；开着中文输入法时，`？` `，` `：` `、` 等全角标点同样直接生效。

## 功能

<table>
  <tr>
    <td colspan="3" valign="top">
      <h3>Reading with your agent</h3>
      <p>在终端分屏里边读边聊，问题和上下文紧贴当前段落。即使在图形模式下，当前页正文也会以隐藏文本层保留在终端里，隔壁的 <b>Claude Code</b>、<b>Codex</b>、<b>Pi</b> 或任意抓屏命令（如 <code>rex capture</code>、<code>kitty @ get-text</code>）都能直接读到你正在看的这一页，不必来回复制。</p>
      <img src="docs/assets/agent.webp" width="100%" alt="左侧终端运行 epv 阅读《野草》，右侧分屏的 Agent 直接读取当前页正文并回答问题">
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <h3>字是排过的 · 四种底色</h3>
      <p>苹方 20 号、1.8 倍行高，整数汉字两端对齐、上标注释；窗口够宽自动双页，<code>m</code> 切翻页或滚动，<code>c</code> 切白、羊皮纸、护眼绿、深色，退出原样还回终端配色。</p>
      <img src="docs/assets/themes.png" width="100%" alt="同一页《秋夜》在白色、羊皮纸、护眼绿、深色四种底色下的排版效果">
    </td>
    <td width="33%" valign="top">
      <h3>换一副开源字体</h3>
      <p>按 <code>T</code> 用字形本身预览字体。内置<b>思源宋体</b>、<b>霞鹜文楷</b>、<b>霞鹜新致宋</b>与<b>朱雀仿宋</b>，按回车按需下载，经 SHA-256 校验，只存于应用目录，不污染系统字体。</p>
      <img src="docs/assets/fonts.png" width="100%" alt="按 T 打开字体列表，每款字体使用自身字形预览，支持按需下载开源中文字体">
    </td>
    <td width="33%" valign="top">
      <h3>划线、想法与导出</h3>
      <p>鼠标拖选或按 <code>v</code> 逐句选中，<code>1</code>–<code>4</code> 四色划线、<code>s</code> 切马克笔/波浪线/直线、<code>n</code> 写想法、<code>u</code> 撤销。按 <code>i</code> 看笔记并按 <code>e</code> 导出 Markdown。</p>
      <img src="docs/assets/help.png" width="100%" alt="按 ? 呼出的快捷键帮助面板，包含全部阅读、批注与外观快捷键">
    </td>
  </tr>
</table>

<details>
<summary><b>快捷键速查</b></summary>

<br>

| 分类 | 按键 | 说明 |
| :--- | :--- | :--- |
| **阅读与跳转** | `Space` / `→`、`b` / `←` | 下一页、上一页 |
| | `j` / `k` | 向下、向上滚动 |
| | `{` / `}`、`g` / `G` | 上 / 下一章、章首 / 章末 |
| | `o` / `O`、`:` | 返回刚才的位置 / 前进、跳到百分比 |
| **查找与书架** | `/`、`n` / `N` | 全书搜索、下一处 / 上一处匹配 |
| | `Tab`、`i`、`B` | 目录、笔记列表（内按 `e` 导出 Markdown）、书架 |
| | `f` / `F`、`Enter` | 切换并打开文内链接或注释 |
| **划线与想法** | `v`、`j` / `k`、`J` / `K` | 逐句选择、移动选区、多选 / 少选一句 |
| | `1` – `4`、`s` | 四色划线、切换样式（马克笔 / 波浪线 / 直线） |
| | `n`、`y`、`d` / `u` | 写想法、复制、删除 / 撤销 |
| **外观与设置** | `+` / `-`、`<` / `>` | 调整字号（图形模式）、调整页宽 |
| | `T`、`c`、`m` | 切换字体（图形模式）、切换底色、翻页或滚动 |
| | `,`、`?`、`q` | 设置、帮助、关闭弹窗或退出 |

</details>

<details>
<summary><b>命令行与本地数据</b></summary>

<br>

```sh
epv                                    # 接着读上次那本书
epv --export 书.epub > 笔记.md          # 导出划线与想法为 Markdown
epv --probe                            # 查看终端能力与图形协议探测结果
epv --gfx 书.epub                      # 强制图形模式（--text 强制文字模式）
epv --font "LXGW WenKai" --line-height 1.8 书.epub
epv --chapter 2 书.epub                # 从指定章节（从 0 开始）打开
epv --transparent 书.epub              # 图形模式下保持透明背景
epv --ambiguous-width=auto|narrow|wide # 指定全半角歧义字符宽度
```

- **本地数据**：进度、设置与划线保存在 `~/.local/state/epubview`（可通过 `EPUBVIEW_STATE_DIR` 或 `XDG_STATE_HOME` 覆盖），完全离线、无遥测，也不改动原 EPUB；仅在主动下载字体时访问网络。
- **笔记导出**：应用内导出默认写入 `~/Downloads`（可通过 `EPUBVIEW_EXPORT_DIR` 覆盖）。
- **版本更新重定位**：替换新版 EPUB 时，已有划线会按正文内容自动重新找回位置；确实找不到的批注会以灰色保留在笔记列表里，不会丢失。

</details>

<p align="center">
  <sub>完全离线，无遥测，不改动原 EPUB 文件。 · <a href="https://epubview.kumi.im/">官网</a> · <a href="README.en.md">English</a> · <a href="LICENSE">MIT</a></sub>
</p>
