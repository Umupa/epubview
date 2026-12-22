pub mod annotation_list;
pub mod help;
pub mod picker;
pub mod popover;
pub mod settings_ui;
pub mod toast;

use std::time::{Duration, Instant};

use unicode_segmentation::UnicodeSegmentation;

use crate::layout::WidthPolicy;
use crate::term::grid::{CellGrid, CellStyle};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OverlayRect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl OverlayRect {
    #[inline]
    pub fn contains(&self, col: u16, row: u16) -> bool {
        col >= self.x && col < self.x + self.w && row >= self.y && row < self.y + self.h
    }

    #[inline]
    pub fn inner_x(&self) -> u16 {
        self.x + 1
    }

    #[inline]
    pub fn inner_y(&self) -> u16 {
        self.y + 1
    }

    #[inline]
    pub fn inner_w(&self) -> u16 {
        self.w.saturating_sub(2)
    }

    #[inline]
    pub fn inner_h(&self) -> u16 {
        self.h.saturating_sub(2)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelTab {
    #[default]
    Toc,
    Annotations,
}

impl PanelTab {
    #[inline]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Toc => Self::Annotations,
            Self::Annotations => Self::Toc,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HighlightFlash {
    pub ann_id: String,
    pub started: Instant,
}

impl HighlightFlash {
    const PULSE1_END_MS: u64 = 260;
    const GAP_END_MS: u64 = 420;
    const TOTAL_MS: u64 = 700;

    pub fn new(ann_id: String) -> Self {
        Self {
            ann_id,
            started: Instant::now(),
        }
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) >= Duration::from_millis(Self::TOTAL_MS)
    }

    pub fn is_bright(&self, now: Instant) -> bool {
        let ms = now.saturating_duration_since(self.started).as_millis() as u64;
        ms < Self::PULSE1_END_MS || (Self::GAP_END_MS..Self::TOTAL_MS).contains(&ms)
    }

    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let elapsed_ms = now.saturating_duration_since(self.started).as_millis() as u64;
        let next_ms = if elapsed_ms < Self::PULSE1_END_MS {
            Self::PULSE1_END_MS
        } else if elapsed_ms < Self::GAP_END_MS {
            Self::GAP_END_MS
        } else if elapsed_ms < Self::TOTAL_MS {
            Self::TOTAL_MS
        } else {
            return None;
        };
        Some(self.started + Duration::from_millis(next_ms))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastAlign {
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub expires_at: Instant,
    pub align: ToastAlign,
}

impl Toast {
    pub fn right_hint(message: impl Into<String>, duration: Duration) -> Self {
        Self {
            message: message.into(),
            expires_at: Instant::now() + duration,
            align: ToastAlign::Right,
        }
    }

    pub fn left_notice(message: impl Into<String>, duration: Duration) -> Self {
        Self {
            message: message.into(),
            expires_at: Instant::now() + duration,
            align: ToastAlign::Left,
        }
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now >= self.expires_at
    }
}

pub fn paint_toast(
    grid: &mut CellGrid,
    toast: &Toast,
    policy: &WidthPolicy,
    muted_style: CellStyle,
    min_left_x: u16,
    max_left_end_x: Option<u16>,
) {
    let cols = grid.cols();
    let rows = grid.rows();
    if cols == 0 || rows == 0 {
        return;
    }
    let y = rows.saturating_sub(1);
    match toast.align {
        ToastAlign::Right => {
            let msg_w = policy.str_width(&toast.message) as u16;
            let right_margin = if cols >= msg_w + 2 { 2 } else { 0 };
            let x = cols.saturating_sub(msg_w + right_margin);
            grid.put_str(
                x,
                y,
                cols.saturating_sub(x),
                &toast.message,
                policy,
                muted_style,
            );
        }
        ToastAlign::Left => {
            let x = min_left_x.saturating_add(if cols >= 6 { 2 } else { 0 });
            if x >= cols {
                return;
            }
            let end_x = max_left_end_x
                .unwrap_or_else(|| cols.saturating_sub(2))
                .min(cols);
            let avail = end_x.saturating_sub(x);
            if avail == 0 {
                return;
            }
            let text = truncate_to_width(&toast.message, avail, policy);
            grid.put_str(x, y, avail, &text, policy, muted_style);
        }
    }
}

pub fn truncate_to_width(text: &str, max_cols: u16, policy: &WidthPolicy) -> String {
    let max_cols = max_cols as usize;
    if max_cols == 0 {
        return String::new();
    }
    if policy.str_width(text) <= max_cols {
        return text.to_owned();
    }
    let ell_w = policy.grapheme_width("…").max(1) as usize;
    if max_cols <= ell_w {
        return "…".to_owned();
    }
    let budget = max_cols - ell_w;
    let mut used = 0usize;
    let mut out = String::new();
    for g in text.graphemes(true) {
        let w = policy.grapheme_width(g) as usize;
        if used + w > budget {
            break;
        }
        out.push_str(g);
        used += w;
    }
    out.push('…');
    out
}
