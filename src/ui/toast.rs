use std::time::{Duration, Instant};

use crate::i18n::tr;
use crate::layout::WidthPolicy;
use crate::term::grid::CellGrid;
use crate::term::palette::Palette;

pub const FIRST_RUN_HINT_DURATION: Duration = Duration::from_secs(4);
pub const LABEL_TOAST_DURATION: Duration = Duration::from_millis(1200);
pub const COPY_FLASH_DURATION: Duration = Duration::from_millis(150);
pub fn first_run_hint() -> &'static str {
    tr("Press ? to look around", "按 ? 看看怎么用")
}

pub struct ToastState {
    first_run_until: Option<Instant>,
    label_toast: Option<(String, Instant)>,
    copy_flash_until: Option<Instant>,
}

impl ToastState {
    pub fn new(show_first_run_hint: bool) -> Self {
        Self::new_at(show_first_run_hint, Instant::now())
    }

    pub fn new_at(show_first_run_hint: bool, now: Instant) -> Self {
        Self {
            first_run_until: show_first_run_hint.then(|| now + FIRST_RUN_HINT_DURATION),
            label_toast: None,
            copy_flash_until: None,
        }
    }

    pub fn trigger_label(&mut self, label: impl Into<String>) {
        self.trigger_label_at(label, Instant::now());
    }

    pub fn trigger_label_at(&mut self, label: impl Into<String>, now: Instant) {
        self.label_toast = Some((label.into(), now + LABEL_TOAST_DURATION));
    }

    pub fn trigger_copy_flash(&mut self) {
        self.trigger_copy_flash_at(Instant::now());
    }

    pub fn trigger_copy_flash_at(&mut self, now: Instant) {
        self.copy_flash_until = Some(now + COPY_FLASH_DURATION);
    }

    pub fn is_copy_flash_active(&self, now: Instant) -> bool {
        self.copy_flash_until.is_some_and(|until| now < until)
    }

    pub fn clear_copy_flash(&mut self) {
        self.copy_flash_until = None;
    }

    pub fn dismiss_first_run_hint(&mut self) -> bool {
        self.first_run_until.take().is_some()
    }

    pub fn first_run_hint_label(&self, now: Instant) -> Option<&'static str> {
        match self.first_run_until {
            Some(until) if now < until => Some(first_run_hint()),
            _ => None,
        }
    }

    pub fn active_label(&self, now: Instant) -> Option<&str> {
        match &self.label_toast {
            Some((label, until)) if now < *until => Some(label),
            _ => None,
        }
    }

    pub fn expire(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if let Some(until) = self.first_run_until
            && now >= until
        {
            self.first_run_until = None;
            changed = true;
        }
        if let Some((_, until)) = &self.label_toast
            && now >= *until
        {
            self.label_toast = None;
            changed = true;
        }
        if let Some(until) = self.copy_flash_until
            && now >= until
        {
            self.copy_flash_until = None;
            changed = true;
        }
        changed
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        [
            self.first_run_until,
            self.label_toast.as_ref().map(|(_, t)| *t),
            self.copy_flash_until,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn paint_label(
        &self,
        now: Instant,
        grid: &mut CellGrid,
        policy: &WidthPolicy,
        palette: &Palette,
    ) {
        let Some(label) = self.active_label(now) else {
            return;
        };
        let label_w = policy.str_width(label) as u16;
        let cols = grid.cols();
        let rows = grid.rows();
        let pill_w = (label_w + 4).min(cols);
        let x = cols.saturating_sub(pill_w) / 2;
        let y = rows / 2;

        let bg = palette.surface_elevated_bg;
        let style = palette.muted_on(bg);
        grid.fill_rect(x, y, pill_w, 1, style);
        let text_x = x + pill_w.saturating_sub(label_w) / 2;
        grid.put_str(text_x, y, label_w, label, policy, style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::grid::FrameRenderer;
    use std::num::NonZeroU16;

    #[test]
    fn first_run_hint_mode_toast_and_copy_flash_lifecycle() {
        let t0 = Instant::now();
        let mut toast = ToastState::new_at(true, t0);
        assert_eq!(toast.first_run_hint_label(t0), Some(first_run_hint()));
        assert!(toast.next_deadline().is_some());

        toast.trigger_copy_flash_at(t0);
        assert!(toast.is_copy_flash_active(t0));
        assert_eq!(toast.next_deadline(), Some(t0 + COPY_FLASH_DURATION));
        assert!(toast.expire(t0 + COPY_FLASH_DURATION));
        assert!(!toast.is_copy_flash_active(t0 + COPY_FLASH_DURATION));

        let t1 = t0 + Duration::from_millis(500);
        toast.trigger_label_at("Scroll", t1);
        assert_eq!(toast.active_label(t1), Some("Scroll"));
        assert_eq!(toast.next_deadline(), Some(t1 + LABEL_TOAST_DURATION));

        let policy = WidthPolicy::narrow();
        let palette = Palette::fallback();
        let mut renderer = FrameRenderer::new(40, 12);
        toast.paint_label(t1, renderer.grid_mut(), &policy, &palette);
        let (bytes, _) = renderer.encode_frame();
        let mut vt = vt100::Parser::new(
            NonZeroU16::new(12).unwrap(),
            NonZeroU16::new(40).unwrap(),
            0,
        );
        vt.process(bytes);
        let screen = vt.screen().contents();
        assert!(screen.contains("Scroll"));
        for b in ["┌", "┐", "└", "┘", "─", "│"] {
            assert!(!screen.contains(b), "mode toast must be borderless");
        }

        let t2 = t1 + LABEL_TOAST_DURATION;
        assert!(toast.expire(t2));
        assert_eq!(toast.active_label(t2), None);
        assert_eq!(toast.first_run_hint_label(t2), Some(first_run_hint()));

        let t3 = t0 + FIRST_RUN_HINT_DURATION;
        assert!(toast.expire(t3));
        assert_eq!(toast.first_run_hint_label(t3), None);
        assert_eq!(toast.next_deadline(), None);
        assert!(!toast.expire(t3));
    }
}
