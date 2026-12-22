use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use crate::annotations::{AnnotationManager, export};
use crate::app::{App, AppOptions, NextBook, ReadingEnd};
use crate::epub::EpubBook;
use crate::gfx::{self, font_store, protocol::TransferMedium};
use crate::layout::AmbiguousWidthOption;
use crate::settings::RenderMode;
use crate::state::StateStore;
use crate::term::TerminalSession;
use crate::term::probe;

enum CliAction {
    Probe,
    ProbeGfx,
    Export {
        path: PathBuf,
    },
    Open {
        path: Option<PathBuf>,
        ambiguous: AmbiguousWidthOption,
        options: AppOptions,
    },
    Help,
}

fn program_name() -> &'static str {
    match std::env::args()
        .next()
        .and_then(|p| {
            Path::new(&p)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .as_deref()
    {
        Some("epubview") => "epubview",
        _ => "epv",
    }
}

fn parse_args() -> Result<CliAction, String> {
    let mut args = std::env::args().skip(1);
    let mut probe_mode = false;
    let mut probe_gfx_mode = false;
    let mut export_mode = false;
    let mut options = AppOptions::default();
    let mut ambiguous = AmbiguousWidthOption::Auto;
    let mut path: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--probe" => probe_mode = true,
            "--probe-gfx" => probe_gfx_mode = true,
            "--export" => export_mode = true,
            "--gfx" => options.render_mode_override = Some(RenderMode::Graphics),
            "--text" => options.render_mode_override = Some(RenderMode::Text),
            "--transparent" => options.gfx_transparent_override = true,
            "--font" => {
                options.gfx_font_override = Some(
                    args.next()
                        .ok_or_else(|| "--font requires a font family name".to_string())?,
                );
            }
            s if s.starts_with("--font=") => {
                options.gfx_font_override = Some(s["--font=".len()..].to_string());
            }
            "--line-height" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--line-height requires a float (e.g. 1.6)".to_string())?;
                options.gfx_line_height_override = Some(
                    val.parse::<f64>()
                        .map_err(|_| format!("invalid --line-height value: {val}"))?,
                );
            }
            s if s.starts_with("--line-height=") => {
                let val = &s["--line-height=".len()..];
                options.gfx_line_height_override = Some(
                    val.parse::<f64>()
                        .map_err(|_| format!("invalid --line-height value: {val}"))?,
                );
            }
            "--chapter" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--chapter requires a 0-based index".to_string())?;
                options.chapter_override = Some(
                    val.parse::<usize>()
                        .map_err(|_| format!("invalid --chapter value: {val}"))?,
                );
            }
            s if s.starts_with("--chapter=") => {
                let val = &s["--chapter=".len()..];
                options.chapter_override = Some(
                    val.parse::<usize>()
                        .map_err(|_| format!("invalid --chapter value: {val}"))?,
                );
            }
            "--gfx-medium" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--gfx-medium requires shm|temp|direct".to_string())?;
                options.gfx_medium_override = Some(parse_medium(&val)?);
            }
            s if s.starts_with("--gfx-medium=") => {
                let val = &s["--gfx-medium=".len()..];
                options.gfx_medium_override = Some(parse_medium(val)?);
            }
            "-h" | "--help" => return Ok(CliAction::Help),
            "--ambiguous-width" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--ambiguous-width requires auto|narrow|wide".to_string())?;
                ambiguous = parse_ambiguous(&val)?;
            }
            s if s.starts_with("--ambiguous-width=") => {
                let val = &s["--ambiguous-width=".len()..];
                ambiguous = parse_ambiguous(val)?;
            }
            s if s.starts_with('-') => {
                return Err(format!("unknown option: {s}"));
            }
            _ => {
                if path.is_some() {
                    return Err("only one EPUB path may be specified".to_string());
                }
                path = Some(PathBuf::from(arg));
            }
        }
    }

    if probe_mode {
        Ok(CliAction::Probe)
    } else if probe_gfx_mode {
        Ok(CliAction::ProbeGfx)
    } else if export_mode {
        let p = path.ok_or_else(|| "--export requires <file.epub>".to_string())?;
        Ok(CliAction::Export { path: p })
    } else {
        Ok(CliAction::Open {
            path,
            ambiguous,
            options,
        })
    }
}

fn parse_medium(val: &str) -> Result<TransferMedium, String> {
    match val {
        "shm" => Ok(TransferMedium::Shm),
        "temp" => Ok(TransferMedium::TempFile),
        "direct" => Ok(TransferMedium::Direct),
        _ => Err(format!("invalid --gfx-medium value: {val}")),
    }
}

fn parse_ambiguous(val: &str) -> Result<AmbiguousWidthOption, String> {
    match val {
        "auto" => Ok(AmbiguousWidthOption::Auto),
        "narrow" => Ok(AmbiguousWidthOption::Narrow),
        "wide" => Ok(AmbiguousWidthOption::Wide),
        _ => Err(format!("invalid --ambiguous-width value: {val}")),
    }
}

fn print_help(prog: &str) {
    println!(
        "\
{prog} <file.epub>              Open book (no args resumes last)
{prog} --text|--gfx <file.epub> Select text or graphics renderer
{prog} --export <file.epub>     Export annotations to Markdown
{prog} --probe                  Probe terminal and graphics capabilities
{prog} --ambiguous-width=auto|narrow|wide"
    );
}

fn print_dim_hint(msg: &str) {
    if std::io::stderr().is_terminal() {
        eprintln!("\x1b[2m{msg}\x1b[0m");
    } else {
        eprintln!("{msg}");
    }
}

pub fn run() -> ExitCode {
    let prog = program_name();
    match parse_args() {
        Ok(CliAction::Help) => {
            print_help(prog);
            ExitCode::SUCCESS
        }
        Ok(CliAction::Probe) => match probe::probe_standalone() {
            Ok(result) => {
                print!("{}", result.format_report());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("{prog}: probe failed: {err}");
                ExitCode::FAILURE
            }
        },
        Ok(CliAction::ProbeGfx) => match gfx::probe_gfx_standalone() {
            Ok(result) => {
                println!("{prog} kitty graphics probe");
                println!("  {}", result.format_summary());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("{prog}: probe-gfx failed: {err}");
                ExitCode::FAILURE
            }
        },
        Ok(CliAction::Export { path }) => {
            if !path.exists() {
                eprintln!("{prog}: file not found: {}", path.display());
                return ExitCode::FAILURE;
            }
            let mut book = match EpubBook::open(&path) {
                Ok(b) => b,
                Err(err) => {
                    eprintln!("{prog}: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let mut mgr =
                AnnotationManager::load_default(&path, book.title(), &book.package.author);
            let mut chapters: Vec<usize> = mgr.annotations().iter().map(|a| a.chapter).collect();
            chapters.sort_unstable();
            chapters.dedup();
            for ch in chapters {
                if let Ok(doc) = book.load_chapter(ch) {
                    mgr.ensure_chapter_resolved(&doc);
                }
            }
            print!("{}", export::render_book_markdown(&book, mgr.annotations()));
            ExitCode::SUCCESS
        }
        Ok(CliAction::Open {
            path,
            ambiguous,
            options,
        }) => {
            let state_store = StateStore::load_default();
            let book_path = match path {
                Some(p) => p,
                None => match state_store.last_book() {
                    Some(last) if last.exists() => last,
                    Some(last) => {
                        eprintln!(
                            "{prog}: last opened book no longer exists: {}",
                            last.display()
                        );
                        return ExitCode::FAILURE;
                    }
                    None => {
                        print_dim_hint(&format!("Usage: {prog} <file.epub>"));
                        return ExitCode::FAILURE;
                    }
                },
            };

            if !book_path.exists() {
                eprintln!("{prog}: file not found: {}", book_path.display());
                return ExitCode::FAILURE;
            }

            let t_open = Instant::now();
            let book = match EpubBook::open(&book_path) {
                Ok(b) => b,
                Err(err) => {
                    eprintln!("{prog}: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let open_us = t_open.elapsed().as_micros() as u64;

            let session = match TerminalSession::enter(ambiguous) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("{prog}: failed to initialize terminal: {err}");
                    return ExitCode::FAILURE;
                }
            };

            let mut options = options;
            let mut store = state_store;
            let mut reading = NextBook {
                path: book_path,
                book,
                open_us,
            };
            let farewell = loop {
                let NextBook {
                    path,
                    book,
                    open_us,
                } = reading;
                match App::run_with_options(path, book, open_us, store, &session, &options) {
                    Ok(ReadingEnd::NextBook(next)) => reading = *next,
                    Ok(ReadingEnd::Closed(line)) => break line,
                    Err(err) => {
                        font_store::shutdown();
                        drop(session);
                        eprintln!("{prog}: {err}");
                        return ExitCode::FAILURE;
                    }
                }
                // `--chapter` was about the book named on the command line.
                options.chapter_override = None;
                store = StateStore::load_default();
            };
            font_store::shutdown();
            drop(session);
            if !farewell.is_empty() {
                print_dim_hint(&farewell);
            }
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("{prog}: {msg}");
            print_dim_hint(&format!("Usage: {prog} <file.epub> (--help for options)"));
            ExitCode::FAILURE
        }
    }
}
