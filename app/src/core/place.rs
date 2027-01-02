//! Where the window goes when it is built again after its graphics device was lost (#131).
//!
//! When Windows restarts the graphics driver, the displays can fall back to another scale or
//! resolution for a few seconds, and Windows then changes the window too. So the size is
//! kept in points, which a change of scale leaves alone, and the place that counts is the one
//! from before the displays changed. A window that is built again while they are still
//! different goes to that place once more when they are back.
//!
//! Pure rules; `win/window.rs` asks Windows for the places and moves the window.

use std::time::{Duration, Instant};

use super::popup::Rect;

/// Pixels per inch at 100%; one pixel is one point there.
const BASE_DPI: f64 = 96.0;

/// Where the window is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// The corner of the whole window, in physical pixels.
    pub left: i32,
    pub top: i32,
    /// The inner size, in points.
    pub width: f64,
    pub height: f64,
    /// Maximised; the rest is then the place it goes back to.
    pub maximized: bool,
}

impl Place {
    /// From the whole window and the size of its frame (title bar and borders), in physical
    /// pixels at `dpi`.
    pub fn new(window: Rect, frame: (i32, i32), dpi: u32, maximized: bool) -> Self {
        let points = |pixels: i32| f64::from(pixels) * BASE_DPI / f64::from(dpi.max(1));
        Self {
            left: window.left,
            top: window.top,
            width: points(window.width() - frame.0),
            height: points(window.height() - frame.1),
            maximized,
        }
    }

    /// The whole window on a screen with `dpi`, where its frame has the size `frame`. Never
    /// smaller than `min`, an inner size in points.
    pub fn window(&self, frame: (i32, i32), dpi: u32, min: (f64, f64)) -> Rect {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "`as` keeps to the i32 range"
        )]
        let pixels = |points: f64| (points * f64::from(dpi) / BASE_DPI).round() as i32;
        Rect {
            left: self.left,
            top: self.top,
            right: self.left + pixels(self.width.max(min.0)) + frame.0,
            bottom: self.top + pixels(self.height.max(min.1)) + frame.1,
        }
    }
}

/// One screen: its area in physical pixels, and its scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub area: Rect,
    pub dpi: u32,
}

/// The displays in a fixed order: Windows lists them in any order, which can be another one
/// after a restart of the driver, and that is no change.
pub fn in_order(mut displays: Vec<Display>) -> Vec<Display> {
    displays.sort_by_key(|d| (d.area.left, d.area.top, d.area.right, d.area.bottom, d.dpi));
    displays
}

/// So long after a change of the displays a loss belongs to it, and the place from before the
/// change counts.
pub const DISPLAY_CHANGE: Duration = Duration::from_secs(10);
/// So long after the window was built again its place is still put right when the displays
/// are back as they were.
pub const WAIT_FOR_DISPLAYS: Duration = Duration::from_secs(60);
/// The displays must have been back so long: Windows may still be changing the window.
pub const DISPLAYS_SETTLED: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
struct Seen {
    place: Place,
    displays: Vec<Display>,
}

/// The rebuilt window waits for the displays to come back.
#[derive(Debug)]
struct Waiting {
    seen: Seen,
    until: Instant,
    back_since: Option<Instant>,
}

/// Remembers the place of the window across losses. Lives as long as the app.
#[derive(Debug, Default)]
pub struct PlaceMemory {
    last: Option<Seen>,
    /// The place from before the displays changed, and when they last changed.
    before: Option<(Seen, Instant)>,
    waiting: Option<Waiting>,
}

impl PlaceMemory {
    /// The window is at `place`; also for every step of a change by Windows itself.
    /// `by_hand`: the user is dragging the window or its border.
    pub fn moved(&mut self, now: Instant, place: Place, displays: Vec<Display>, by_hand: bool) {
        let seen = Seen { place, displays };
        if let Some(last) = self.last.replace(seen.clone()) {
            self.note_change(now, last, &seen);
        }
        // On the displays a remembered place belongs to, the user knows better. On the ones
        // that are there only while the driver restarts, that place still has to come back.
        if by_hand {
            self.before = self
                .before
                .take()
                .filter(|(before, _)| before.displays != seen.displays);
            self.waiting = self
                .waiting
                .take()
                .filter(|w| w.seen.displays != seen.displays);
        }
    }

    /// Keeps the place from before a change of the displays.
    fn note_change(&mut self, now: Instant, last: Seen, seen: &Seen) {
        let recent = self
            .before
            .as_ref()
            .is_some_and(|(_, t)| now.saturating_duration_since(*t) < DISPLAY_CHANGE);
        if last.displays != seen.displays {
            // One restart can change them more than once: the oldest place counts.
            match &mut self.before {
                Some((_, changed)) if recent => *changed = now,
                before => *before = Some((last, now)),
            }
        } else if !recent {
            // Long after the change, so not by it.
            self.before = None;
        }
    }

    /// The device of the window is lost: the place for the next window.
    pub fn lost(&mut self, now: Instant) -> Option<Place> {
        let waiting = self.waiting.take().filter(|w| now < w.until);
        let before = self.before.take().filter(|(seen, changed)| {
            now.saturating_duration_since(*changed) < DISPLAY_CHANGE
                || self
                    .last
                    .as_ref()
                    .is_some_and(|last| last.displays == seen.displays)
        });
        if let Some(seen) = waiting.map(|w| w.seen).or(before.map(|(seen, _)| seen)) {
            self.last = Some(seen);
        }
        self.last.as_ref().map(|seen| seen.place)
    }

    /// The window is built again, at the place of [`Self::lost`], with these displays.
    pub fn rebuilt(&mut self, now: Instant, displays: &[Display]) {
        self.waiting = self
            .last
            .clone()
            .filter(|seen| seen.displays != displays)
            .map(|seen| Waiting {
                seen,
                until: now + WAIT_FOR_DISPLAYS,
                back_since: None,
            });
    }

    /// Whether [`Self::due`] must be asked again soon.
    pub fn is_waiting(&self, now: Instant) -> bool {
        self.waiting.as_ref().is_some_and(|w| now < w.until)
    }

    /// The place to put the window at now, once: the displays are back as they were.
    pub fn due(&mut self, now: Instant, displays: &[Display]) -> Option<Place> {
        let waiting = self.waiting.as_mut()?;
        if now >= waiting.until {
            self.waiting = None;
            return None;
        }
        if waiting.seen.displays != displays {
            waiting.back_since = None;
            return None;
        }
        let since = *waiting.back_since.get_or_insert(now);
        if now.saturating_duration_since(since) < DISPLAYS_SETTLED {
            return None;
        }
        self.before = None;
        self.last = self.waiting.take().map(|w| w.seen);
        self.last.as_ref().map(|seen| seen.place)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: (f64, f64) = (520.0, 440.0);

    fn display(width: i32, height: i32, dpi: u32) -> Vec<Display> {
        vec![Display {
            area: Rect {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
            dpi,
        }]
    }

    /// The frame of a window in Windows 11, which does not grow in step with the scale.
    fn frame(dpi: u32) -> (i32, i32) {
        match dpi {
            96 => (16, 39),
            144 => (22, 56),
            _ => (26, 71),
        }
    }

    /// A window as winit and Windows treat it: a change of scale keeps the size in points,
    /// and may move the window.
    struct Window {
        rect: Rect,
        displays: Vec<Display>,
    }

    impl Window {
        fn dpi(&self) -> u32 {
            self.displays[0].dpi
        }

        fn place(&self) -> Place {
            Place::new(self.rect, frame(self.dpi()), self.dpi(), false)
        }

        fn put(&mut self, place: Place) {
            self.rect = place.window(frame(self.dpi()), self.dpi(), MIN);
        }

        fn change(&mut self, displays: Vec<Display>) {
            let mut place = self.place();
            place.left = place.left * displays[0].area.right / self.displays[0].area.right;
            place.top += 7;
            self.displays = displays;
            self.rect = place.window(frame(self.dpi()), self.dpi(), (0.0, 0.0));
        }

        fn tell(&self, memory: &mut PlaceMemory, now: Instant) {
            memory.moved(now, self.place(), self.displays.clone(), false);
        }
    }

    fn window(displays: Vec<Display>) -> Window {
        let dpi = displays[0].dpi;
        let mut w = Window {
            rect: Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            displays,
        };
        w.put(Place {
            left: 900,
            top: 300,
            width: 720.0,
            height: 680.0,
            maximized: false,
        });
        assert_eq!(w.dpi(), dpi);
        w
    }

    const SECOND: Duration = Duration::from_secs(1);

    /// The report: 2880x1800 at 150%, which falls back to 100% while the driver restarts.
    #[test]
    fn the_window_keeps_its_size_and_place_however_often_the_driver_restarts() {
        let normal = display(2880, 1800, 144);
        for fallback in [display(2880, 1800, 96), display(1024, 768, 96)] {
            // Whether the displays are back before the window is built again, or after it.
            for back_first in [true, false] {
                let mut memory = PlaceMemory::default();
                let mut now = Instant::now();
                let mut w = window(normal.clone());
                let start = w.rect;
                assert_eq!((start.width() - 22, start.height() - 56), (1080, 1020));
                w.tell(&mut memory, now);
                for round in 0..8 {
                    now += SECOND * 30;
                    w.change(fallback.clone());
                    w.tell(&mut memory, now);
                    assert_ne!(w.rect, start);
                    let place = memory.lost(now).unwrap();
                    now += SECOND * 2;
                    if back_first {
                        w.displays = normal.clone();
                    }
                    w.put(place);
                    memory.rebuilt(now, &w.displays);
                    w.tell(&mut memory, now);
                    assert_eq!(memory.is_waiting(now), !back_first);
                    if !back_first {
                        now += SECOND;
                        assert_eq!(memory.due(now, &w.displays), None);
                        now += SECOND;
                        w.change(normal.clone());
                        w.tell(&mut memory, now);
                        assert_eq!(memory.due(now, &w.displays), None, "not settled");
                        now += DISPLAYS_SETTLED;
                        w.put(memory.due(now, &w.displays).unwrap());
                        w.tell(&mut memory, now);
                        assert!(!memory.is_waiting(now));
                    }
                    assert_eq!(w.rect, start, "round {round}, back first: {back_first}");
                }
            }
        }
    }

    #[test]
    fn a_loss_while_the_window_waits_for_the_displays_forgets_nothing() {
        let (normal, fallback) = (display(2880, 1800, 144), display(1024, 768, 96));
        let mut memory = PlaceMemory::default();
        let mut now = Instant::now();
        let mut w = window(normal.clone());
        let start = w.place();
        w.tell(&mut memory, now);
        w.change(fallback.clone());
        w.tell(&mut memory, now);
        for _ in 0..4 {
            assert_eq!(memory.lost(now), Some(start));
            now += DISPLAY_CHANGE + SECOND;
            memory.rebuilt(now, &fallback);
            w.tell(&mut memory, now);
        }
        now += SECOND;
        assert_eq!(memory.due(now, &normal), None);
        // Back to the fallback: the wait starts again.
        assert_eq!(memory.due(now + SECOND / 2, &fallback), None);
        assert_eq!(memory.due(now + SECOND, &normal), None);
        assert_eq!(memory.due(now + SECOND * 2, &normal), Some(start));
        assert_eq!(memory.due(now + SECOND * 3, &normal), None, "only once");
    }

    /// The displays changed and came back before the app noticed the loss, as with a window
    /// in the tray or a minimised one.
    #[test]
    fn a_loss_that_shows_later_still_uses_the_place_from_before() {
        let (normal, fallback) = (display(2880, 1800, 144), display(1024, 768, 96));
        let mut memory = PlaceMemory::default();
        let now = Instant::now();
        let mut w = window(normal.clone());
        let start = w.place();
        w.tell(&mut memory, now);
        w.change(fallback);
        w.tell(&mut memory, now);
        w.change(normal.clone());
        w.tell(&mut memory, now + SECOND * 4);
        assert_ne!(w.place(), start);
        assert_eq!(memory.lost(now + SECOND * 3600), Some(start));
        memory.rebuilt(now, &normal);
        assert!(!memory.is_waiting(now));
    }

    #[test]
    fn what_the_user_does_counts() {
        let (normal, other) = (display(2880, 1800, 144), display(2880, 1800, 192));
        let now = Instant::now();
        let mut memory = PlaceMemory::default();
        assert_eq!(memory.lost(now), None);
        let mut w = window(normal.clone());
        w.tell(&mut memory, now);
        // Another scale, chosen in Windows: the same points, more pixels.
        w.change(other.clone());
        w.tell(&mut memory, now);
        let later = now + DISPLAY_CHANGE;
        let place = memory.lost(later).unwrap();
        assert_eq!(place, w.place());
        assert!((place.width - 720.0).abs() < 1.0);
        memory.rebuilt(later, &other);
        assert!(!memory.is_waiting(later));
        // Moved and made larger.
        let moved = Place {
            left: 40,
            width: 900.0,
            ..place
        };
        memory.moved(later, moved, other.clone(), false);
        assert_eq!(memory.lost(later), Some(moved));
        // After a display change that is long over, too.
        memory.moved(later, moved, normal, false);
        memory.moved(later, moved, other.clone(), false);
        let larger = Place {
            width: 1000.0,
            ..moved
        };
        memory.moved(later + DISPLAY_CHANGE, larger, other, false);
        assert_eq!(memory.lost(later + DISPLAY_CHANGE), Some(larger));
    }

    /// Dragged right after the displays came back: also within the 10 s in which a change of
    /// the place otherwise counts as one by Windows, and hours later.
    #[test]
    fn a_window_dragged_after_the_displays_came_back_stays_there() {
        let (normal, fallback) = (display(2880, 1800, 144), display(1024, 768, 96));
        for by_hand in [true, false] {
            for wait in [SECOND, SECOND * 3600] {
                let mut memory = PlaceMemory::default();
                let now = Instant::now();
                let mut w = window(normal.clone());
                let start = w.place();
                w.tell(&mut memory, now);
                w.change(fallback.clone());
                w.tell(&mut memory, now);
                w.change(normal.clone());
                w.tell(&mut memory, now + SECOND);
                let dragged = Place { left: 40, ..start };
                memory.moved(now + SECOND * 2, dragged, normal.clone(), by_hand);
                let expected = if by_hand { dragged } else { start };
                assert_eq!(memory.lost(now + SECOND * 2 + wait), Some(expected));
            }
        }
    }

    #[test]
    fn a_drag_while_the_window_waits_counts_only_on_its_own_displays() {
        let (normal, fallback) = (display(2880, 1800, 144), display(1024, 768, 96));
        let now = Instant::now();
        for on_fallback in [true, false] {
            let mut memory = PlaceMemory::default();
            let w = window(normal.clone());
            let start = w.place();
            w.tell(&mut memory, now);
            assert_eq!(memory.lost(now), Some(start));
            memory.rebuilt(now, &fallback);
            let dragged = Place { left: 40, ..start };
            memory.moved(now, dragged, fallback.clone(), on_fallback);
            memory.moved(now + SECOND, dragged, normal.clone(), !on_fallback);
            assert_eq!(memory.is_waiting(now + SECOND), on_fallback);
            assert_eq!(memory.due(now + SECOND, &normal), None);
            let due = memory.due(now + SECOND * 2, &normal);
            assert_eq!(due, on_fallback.then_some(start));
            let expected = if on_fallback { start } else { dragged };
            assert_eq!(memory.lost(now + SECOND * 2), Some(expected));
        }
    }

    #[test]
    fn the_order_in_which_windows_lists_the_displays_does_not_matter() {
        let left = display(1920, 1080, 96)[0];
        let right = Display {
            area: Rect {
                left: 1920,
                top: 0,
                right: 4800,
                bottom: 1800,
            },
            dpi: 144,
        };
        assert_eq!(in_order(vec![right, left]), in_order(vec![left, right]));
        let other = Display { dpi: 96, ..right };
        assert_ne!(in_order(vec![other, left]), in_order(vec![left, right]));
    }

    #[test]
    fn displays_that_do_not_come_back_are_not_waited_for_for_ever() {
        let (normal, other) = (display(2880, 1800, 144), display(1920, 1080, 96));
        let now = Instant::now();
        let mut memory = PlaceMemory::default();
        let w = window(normal.clone());
        w.tell(&mut memory, now);
        memory.lost(now);
        memory.rebuilt(now, &other);
        assert_eq!(memory.due(now + SECOND, &other), None);
        assert!(memory.is_waiting(now));
        assert_eq!(memory.due(now + WAIT_FOR_DISPLAYS, &normal), None);
        assert!(!memory.is_waiting(now + WAIT_FOR_DISPLAYS));
    }

    #[test]
    fn sizes_follow_the_scale_and_keep_to_the_minimum() {
        let place = Place {
            left: -50,
            top: 10,
            width: 720.0,
            height: 680.0,
            maximized: true,
        };
        for (dpi, width, height) in [(96, 720, 680), (144, 1080, 1020), (192, 1440, 1360)] {
            let window = place.window((20, 50), dpi, MIN);
            assert_eq!(
                window,
                Rect {
                    left: -50,
                    top: 10,
                    right: -50 + width + 20,
                    bottom: 10 + height + 50
                }
            );
            assert_eq!(Place::new(window, (20, 50), dpi, true), place);
        }
        // What was left of the window in the report.
        let small = Place {
            width: 312.0,
            height: 291.0,
            ..place
        };
        let window = small.window((0, 0), 144, MIN);
        assert_eq!((window.width(), window.height()), (780, 660));
    }

    /// At a scale that does not divide evenly the size must not creep.
    #[test]
    fn rounding_does_not_add_up() {
        for dpi in [96, 120, 144, 168, 192, 216] {
            for width in 800..900 {
                let start = Rect {
                    left: 3,
                    top: 4,
                    right: 3 + width,
                    bottom: 904,
                };
                let mut window = start;
                for _ in 0..50 {
                    window =
                        Place::new(window, (16, 39), dpi, false).window((16, 39), dpi, (0.0, 0.0));
                }
                assert_eq!(window, start, "{dpi}");
            }
        }
    }
}
