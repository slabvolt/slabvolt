//! The Reduce motion preference (#200), shared through the egui context.
//!
//! With it on, animated overlays stand still, pulses and fades become static
//! highlights, the startup animation is skipped and view transitions (the
//! log console sliding in, widget easing, scrolling into view) are instant.
//! Colour and text keep carrying what the motion carried.

use egui::{Context, Id};

fn id() -> Id {
    Id::NULL.with("slabvolt-reduce-motion")
}

/// Record whether reduce motion is on for this context.
pub fn set(ctx: &Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(id(), on));
}

/// Whether reduce motion is on for this context (off until [`set`]).
pub fn reduced(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(id())).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_motion_is_off_until_set_and_follows_the_last_setting() {
        let ctx = Context::default();
        assert!(!reduced(&ctx));
        set(&ctx, true);
        assert!(reduced(&ctx));
        set(&ctx, false);
        assert!(!reduced(&ctx));
    }
}
