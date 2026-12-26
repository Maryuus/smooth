//! Where the islands of one screen go.
use crate::state::State;
use crate::ui::Ctx;
use crate::views::bar;
use smooth_compose::painter::Shared;
use smooth_core::config::{Edge, Island};
use smooth_core::layout::{fit_apps, grow, row, Item, Placed};
use smooth_core::{rect, Rect};
use std::cmp::Ordering;

pub const GAP: f32 = 8.0;
pub const MARGIN: f32 = 4.0;

pub fn margin(st: &State) -> f32 {
    st.cfg.bar.margin
}
/// The strip kept free for the bar so maximised windows end cleanly just above the bubbles.
pub fn strip(st: &State) -> f32 {
    bar::H + margin(st) * 2.0
}

/// Places in units of the interface, on a screen of `w`×`h` such units. Fills in `ctx.apps`.
/// `grown`: an island that has turned into a panel of that size; the others make room for it.
pub fn islands(st: &State, sh: &Shared, ctx: &mut Ctx, grown: Option<(Island, (f32, f32))>) -> Vec<(Island, Rect)> {
    let m = margin(st);
    let order = &st.cfg.bar.order;
    let split_pill = st.cfg.bar.top_pill && st.cfg.bar.edge == Edge::Bottom && order.contains(&Island::Pill);
    let row_order: Vec<Island> = order.iter().copied().filter(|i| !(split_pill && *i == Island::Pill)).collect();
    let mid = row_order.iter().position(|i| *i == Island::Pill).unwrap_or(row_order.len() / 2);
    let mut items: Vec<_> = row_order.iter().map(|i| Item { kind: *i, w: if *i == Island::Apps { 0.0 } else { bar::size(st, sh, *ctx, *i).0 } }).collect();
    // Keep the user's position in the order even when all favourite apps are closed.
    items.retain(|i| i.kind != Island::Tray || i.w > 0.0);
    // The apps take what the others leave.
    let n = st.tasks_on(ctx.monitor).len();
    loop {
        let others: f32 = items.iter().filter(|i| i.kind != Island::Apps).map(|i| i.w + GAP).sum();
        let (least, room) = (10.0 + bar::SLOT, ctx.w - m * 2.0 - others);
        ctx.apps = fit_apps(n, bar::SLOT, least, room);
        if ctx.apps >= n.min(4) && room >= least {
            break;
        }
        // Too tight: apps matter more than the widgets, and those furthest from the pill go first.
        let far = |i: &Item<Island>| row_order.iter().position(|o| *o == i.kind).unwrap_or(mid).abs_diff(mid);
        let Some(out) = items.iter().filter(|i| !i.kind.fixed()).max_by_key(|i| far(i)).map(|i| i.kind) else { break };
        items.retain(|i| i.kind != out);
    }
    for i in items.iter_mut().filter(|i| i.kind == Island::Apps) {
        i.w = bar::size(st, sh, *ctx, Island::Apps).0;
    }
    let mut placed = row(&items, ctx.w, GAP);
    let row_grown = grown.filter(|(i, _)| !(split_pill && *i == Island::Pill));
    if let Some((i, s)) = row_grown {
        // A panel stays over its island, and one from the side opens away from the pill.
        let at = row_order.iter().position(|o| *o == i).unwrap_or(mid);
        let hold = match at.cmp(&mid) {
            Ordering::Less => 1.0,
            Ordering::Equal => 0.5,
            Ordering::Greater => 0.0,
        };
        placed = grow(&placed, i, s.0, hold, ctx.w, GAP, m);
    }
    let bottom = st.cfg.bar.edge == Edge::Bottom;
    let place = |p: Placed<Island>| {
        let h = match row_grown {
            Some((i, s)) if i == p.kind => s.1,
            _ if p.kind == Island::Pill => bar::pill_height(st),
            _ => bar::H,
        };
        // Every bubble rests flush at `m` from the edge and panels grow away from the edge.
        (p.kind, rect(p.x, if bottom { ctx.h - m - h } else { m }, p.w, h))
    };
    let mut out: Vec<(Island, Rect)> = placed.into_iter().map(place).collect();
    if split_pill {
        let (w, h) = match grown {
            Some((Island::Pill, (gw, gh))) => (gw.min((ctx.w - 2.0 * m).max(1.0)), gh.min((ctx.h - 2.0 * m).max(1.0))),
            _ => (bar::size(st, sh, *ctx, Island::Pill).0.min((ctx.w - 2.0 * m).max(1.0)), bar::pill_height(st)),
        };
        let x = ((ctx.w - w) / 2.0).round().clamp(m, (ctx.w - w - m).max(m));
        out.push((Island::Pill, rect(x, m, w, h)));
    }
    out
}

/// Keep the whole row clear, even when a notification makes the pill taller.
pub fn popover(st: &State, ctx: Ctx, from: Rect, size: (f32, f32)) -> Rect {
    let m = margin(st);
    let gap = if st.cfg.bar.magnify { 10.0 } else { 6.0 };
    let from_top = st.cfg.bar.edge == Edge::Top || (st.cfg.bar.top_pill && from.cy() < ctx.h / 2.0);
    let bar_h = if from_top && st.cfg.bar.top_pill {
        bar::pill_height(st)
    } else if st.cfg.bar.top_pill {
        bar::H
    } else {
        bar::H.max(bar::pill_height(st))
    };
    let inset = m + bar_h + gap;
    let w = size.0.min((ctx.w - 2.0 * m).max(1.0));
    let h = size.1.min((ctx.h - inset - m).max(1.0));
    let x = (from.cx() - w / 2.0).clamp(m, (ctx.w - w - m).max(m));
    let y = if from_top { inset } else { ctx.h - inset - h };
    rect(x, y, w, h)
}

/// A panel of size `s` that floats next to `from`, away from the edge.
pub fn above(st: &State, ctx: Ctx, from: Rect, s: (f32, f32), gap: f32) -> Rect {
    let m = margin(st);
    let x = (from.cx() - s.0 / 2.0).clamp(m, (ctx.w - s.0 - m).max(m));
    let bottom = ctx.h - m - bar::H;
    let from_top = st.cfg.bar.edge == Edge::Top || (st.cfg.bar.top_pill && from.cy() < ctx.h / 2.0);
    let y = if from_top { from.bottom().max(m + bar::pill_height(st)) + gap } else { from.y.min(bottom) - gap - s.1 };
    rect(x, y.clamp(m, (ctx.h - s.1 - m).max(m)), s.0, s.1)
}
/// A menu at a point: beside the pointer, or next to the bar, never off the screen.
pub fn at(st: &State, ctx: Ctx, x: f32, y: f32, s: (f32, f32)) -> Rect {
    let m = margin(st);
    let band = strip(st);
    if st.cfg.bar.top_pill && st.cfg.bar.edge == Edge::Bottom && y < band {
        return above(st, ctx, rect(x, 0.0, 0.0, m + bar::pill_height(st)), s, 4.0);
    }
    let bottom = st.cfg.bar.edge == Edge::Bottom;
    if if bottom { y > ctx.h - band } else { y < band } {
        return above(st, ctx, rect(x, if bottom { ctx.h - m - bar::H } else { m + bar::H }, 0.0, 0.0), s, 4.0);
    }
    let top = if y + s.1 > ctx.h - m { y - s.1 } else { y };
    rect(x.clamp(m, (ctx.w - s.0 - m).max(m)), top.clamp(m, (ctx.h - s.1 - m).max(m)), s.0, s.1)
}
pub fn middle(ctx: Ctx, s: (f32, f32)) -> Rect {
    rect(((ctx.w - s.0) / 2.0).round(), ((ctx.h - s.1) / 2.0 - 12.0).max(MARGIN).round(), s.0, s.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_compose::Gfx;
    fn screen(w: f32, h: f32) -> (Ctx, State) {
        let look = smooth_platform::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, polish: false, accent: None };
        (Ctx { apps: 0, monitor: 0, w, h }, State::new(Default::default(), look))
    }
    fn shared() -> Shared {
        Gfx::fonts().unwrap()
    }
    #[test]
    fn tray_only_takes_space_for_visible_pins() {
        let sh = shared();
        let (mut ctx, mut st) = screen(1920.0, 1080.0);
        let original = islands(&st, &sh, &mut ctx, None);
        st.cfg.bar.toggle_tray_pin("app:chat:1");
        assert_eq!(islands(&st, &sh, &mut ctx, None), original);
        let mut icon = smooth_platform::tray::Icon::default();
        icon.pin_key = "app:chat:1".into();
        icon.image = Some(smooth_platform::image::Pixels { w: 1, h: 1, bgra: vec![255; 4] }.into());
        st.tray.push(icon);
        let shown = islands(&st, &sh, &mut ctx, None);
        assert!(shown.iter().any(|(i, r)| *i == Island::Tray && r.w > 0.0));
        st.tray[0].hidden = true;
        assert_eq!(islands(&st, &sh, &mut ctx, None), original);
        st.tray[0].hidden = false;
        assert_eq!(islands(&st, &sh, &mut ctx, None), shown);
        for i in 2..=30 {
            let mut other = st.tray[0].clone();
            other.pin_key = format!("app:chat:{i}");
            st.cfg.bar.toggle_tray_pin(&other.pin_key);
            st.tray.push(other);
        }
        let width = bar::size(&st, &sh, ctx, Island::Tray).0;
        assert!(width > 42.0 && width <= ctx.w * 0.2);
    }

    #[test]
    fn neighbours_make_room_for_an_open_panel() {
        let sh = shared();
        for (w, h) in [(1920.0, 1080.0), (2560.0, 1440.0), (1366.0, 768.0), (1080.0, 1920.0)] {
            for grown in [None, Some((Island::Pill, (456.0, 700.0))), Some((Island::Status, (384.0, 500.0)))] {
                let (mut ctx, st) = screen(w, h);
                let v = islands(&st, &sh, &mut ctx, grown);
                assert!(v.iter().any(|i| i.0 == Island::Pill));
                if let Some((i, s)) = grown {
                    let r = v.iter().find(|x| x.0 == i).unwrap().1;
                    assert_eq!((r.w, r.h), s);
                }
                for (i, r) in &v {
                    assert!(r.x >= 0.0 && r.right() <= w && r.y >= 0.0 && r.bottom() <= h, "{i:?} {r:?} on {w}x{h}");
                }
            }
        }
    }
    #[test]
    fn popovers_clear_the_bar_on_both_edges() {
        let sh = shared();
        for (w, h) in [(1920.0, 1080.0), (1366.0, 768.0), (800.0, 600.0), (540.0, 960.0)] {
            let (mut ctx, mut st) = screen(w, h);
            for edge in [Edge::Bottom, Edge::Top] {
                st.cfg.bar.edge = edge;
                let row = islands(&st, &sh, &mut ctx, None);
                for (_, from) in &row {
                    for size in [(640.0, 740.0), (800.0, 478.0), (384.0, 500.0)] {
                        let r = popover(&st, ctx, *from, size);
                        assert!(r.x >= MARGIN && r.right() <= w - MARGIN && r.y >= MARGIN && r.bottom() <= h - MARGIN, "{r:?} on {w}x{h}");
                        for (_, island) in &row {
                            match edge {
                                Edge::Bottom => assert!(r.bottom() + 6.0 <= island.y),
                                Edge::Top => assert!(r.y >= island.bottom() + 6.0),
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn start_and_search_share_an_anchor() {
        let (ctx, mut st) = screen(1920.0, 1080.0);
        st.cfg.bar.magnify = false;
        let button = rect(902.0, 1033.0, 36.0, 32.0);
        for size in [(640.0, 615.0), (800.0, 478.0)] {
            let r = popover(&st, ctx, button, size);
            assert_eq!((r.w, r.h), size);
            assert_eq!(r.cx(), button.cx());
            assert_eq!(r.bottom(), ctx.h - margin(&st) - bar::H - 6.0);
        }
    }
    #[test]
    fn a_full_bar_gives_up_widgets_before_apps() {
        let sh = shared();
        let mut st = screen(0.0, 0.0).1;
        st.cfg.bar.order = Island::ALL.to_vec();
        for w in [1920.0, 1366.0, 1080.0, 800.0] {
            let mut ctx = screen(w, 900.0).0;
            let v = islands(&st, &sh, &mut ctx, None);
            for must in [Island::Pill, Island::Status, Island::Apps] {
                assert!(v.iter().any(|i| i.0 == must), "{must:?} on {w}");
            }
            let (first, last) = (v[0].1, v[v.len() - 1].1);
            assert!(first.x >= MARGIN && (first.x - (w - last.right())).abs() <= 1.0, "{first:?} {last:?} on {w}");
        }
    }
    #[test]
    fn panels_and_menus_stay_on_the_screen() {
        let (ctx, st) = screen(1366.0, 768.0);
        for x in [0.0, 700.0, 1366.0] {
            let r = above(&st, ctx, rect(x, 720.0, 40.0, 40.0), (400.0, 600.0), 10.0);
            assert!(r.x >= MARGIN && r.right() <= ctx.w - MARGIN && r.y >= MARGIN && r.bottom() < 720.0);
            let r = at(&st, ctx, x, 767.0, (200.0, 300.0));
            assert!(r.x >= MARGIN && r.right() <= ctx.w - MARGIN && r.bottom() <= ctx.h);
        }
    }
    #[test]
    fn top_pill_separates_dynamic_island_from_bottom_bar() {
        let sh = shared();
        let (mut ctx, mut st) = screen(1920.0, 1080.0);
        st.cfg.bar.edge = Edge::Bottom;
        st.cfg.bar.top_pill = true;
        let m = margin(&st);
        let resting = islands(&st, &sh, &mut ctx, None);
        let pill = resting.iter().find(|(i, _)| *i == Island::Pill).unwrap().1;
        let apps = resting.iter().find(|(i, _)| *i == Island::Apps).unwrap().1;
        assert_eq!(pill.y, m);
        assert!(((pill.x + pill.w / 2.0) - ctx.w / 2.0).abs() <= 1.0);
        assert_eq!(apps.bottom(), ctx.h - m);
        // Opening a panel from the Dynamic Island grows downward from the top edge.
        let grown = islands(&st, &sh, &mut ctx, Some((Island::Pill, (456.0, 620.0))));
        let open_pill = grown.iter().find(|(i, _)| *i == Island::Pill).unwrap().1;
        assert_eq!(open_pill.y, m);
        assert_eq!((open_pill.w, open_pill.h), (456.0, 620.0));
        // Switching `top_pill` off moves the compact Dynamic Island to the bottom at the exact same height as other bubbles.
        st.cfg.bar.top_pill = false;
        let docked = islands(&st, &sh, &mut ctx, None);
        let pill_b = docked.iter().find(|(i, _)| *i == Island::Pill).unwrap().1;
        let apps_b = docked.iter().find(|(i, _)| *i == Island::Apps).unwrap().1;
        assert_eq!(pill_b.h, apps_b.h);
        assert_eq!(pill_b.bottom(), ctx.h - m);
    }
}
