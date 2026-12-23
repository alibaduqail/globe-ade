//! Direct input rotates about screen axes, even after crossing a pole.
//! After release, integrate exponential drag in seconds rather than frames.
//! Each stroke pushes a globe that is already turning, so strokes add up.
use euclid::{
    Angle,
    default::{Rotation3D, Vector2D, Vector3D},
};
use gpui::TouchPhase;
use std::time::{Duration, Instant};

type MotionVector = Vector2D<f32>;
const PAUSE: Duration = Duration::from_millis(80);
/// How long the globe keeps turning under fingers that have only just landed.
/// Long enough to hide the gap before a quick stroke, short enough to feel caught.
const CATCH: Duration = Duration::from_millis(50);
const DECAY_SECONDS: f32 = 1.65;
/// Radians per second. Any faster and the meridians, which are pi / 7 apart, move
/// more than half that in a 60 Hz frame and appear to turn backwards.
const TOP_SPEED: f32 = 13.;

#[derive(Default)]
enum Motion {
    #[default]
    Still,
    Tracking(Stroke),
    Coasting {
        velocity: MotionVector,
        last: Instant,
    },
}

struct Stroke {
    /// Smoothed speed of the fingers.
    velocity: MotionVector,
    /// What is left of the spin from earlier strokes.
    carry: MotionVector,
    began: Instant,
    moved: Instant,
    /// When the carry last turned the globe.
    last: Instant,
    phased: bool,
}

impl Stroke {
    fn follow(&mut self, delta: MotionVector, now: Instant) {
        let gap = now.saturating_duration_since(self.moved);
        if gap > PAUSE || self.velocity.dot(delta) < 0. {
            self.velocity = MotionVector::zero();
        }
        if self.carry.dot(delta) < 0. {
            self.carry = MotionVector::zero();
        }
        // The first movement has no earlier one to measure from.
        let dt = if gap.is_zero() {
            1. / 60.
        } else {
            gap.as_secs_f32().clamp(1. / 120., 1. / 30.)
        };
        let sample = (delta / dt).with_max_length(8.);
        self.velocity = self.velocity.lerp(sample, 1. - (-dt / 0.035).exp());
        self.moved = now;
    }

    // Let slow, deliberate adjustments land exactly where they end.
    fn gain(&self) -> f32 {
        ((self.velocity.length() - 0.42) / 1.1).clamp(0., 1.)
    }

    // Only the spin that runs along the stroke survives it, so a new direction
    // takes over from the old one.
    fn aligned(&self) -> MotionVector {
        let gain = self.gain();
        if gain == 0. {
            return MotionVector::zero();
        }
        let speed = self.velocity.length();
        let along = self.carry.dot(self.velocity).max(0.) / speed;
        self.velocity / speed * (along * gain).min(TOP_SPEED - speed)
    }

    /// The spin that continues beneath the fingers.
    fn carried(&self, now: Instant) -> MotionVector {
        if now.saturating_duration_since(self.began) < CATCH {
            self.carry
                .with_max_length(TOP_SPEED - self.velocity.length())
        } else {
            self.aligned()
        }
    }
}

pub(super) struct Orbit {
    pub(super) orientation: Rotation3D<f32>,
    motion: Motion,
}

impl Orbit {
    pub(super) fn facing(yaw: f32, pitch: f32) -> Self {
        let orientation = Rotation3D::around_y(Angle::radians(yaw))
            .then(&Rotation3D::around_x(Angle::radians(pitch)))
            .then(&Rotation3D::around_z(Angle::radians(-0.347)));
        Self {
            orientation,
            motion: Motion::Still,
        }
    }

    pub(super) fn stop(&mut self) {
        self.motion = Motion::Still;
    }

    pub(super) fn rotate(&mut self, delta: MotionVector) {
        let angle = delta.length();
        if angle > 0. {
            let turn = Rotation3D::around_axis(
                Vector3D::new(-delta.y, delta.x, 0.),
                Angle::radians(angle),
            );
            self.orientation = self.orientation.then(&turn).normalize();
        }
    }

    pub(super) fn track(&mut self, delta: MotionVector, phase: TouchPhase, now: Instant) {
        if phase == TouchPhase::Cancelled {
            self.stop();
            return;
        }
        self.advance(now);
        let started = phase == TouchPhase::Started;
        let moving = delta != MotionVector::zero();
        if started || moving && !matches!(self.motion, Motion::Tracking(_)) {
            self.motion = Motion::Tracking(Stroke {
                velocity: MotionVector::zero(),
                carry: match &self.motion {
                    Motion::Still => MotionVector::zero(),
                    // macOS starts a gesture twice: fingers down, then moving.
                    Motion::Tracking(stroke) => stroke.carry,
                    Motion::Coasting { velocity, .. } => *velocity,
                },
                began: now,
                moved: now,
                last: now,
                phased: started,
            });
        }
        if moving && let Motion::Tracking(stroke) = &mut self.motion {
            stroke.follow(delta, now);
            self.rotate(delta);
        }
        if phase == TouchPhase::Ended
            && let Motion::Tracking(stroke) = std::mem::take(&mut self.motion)
            && now.saturating_duration_since(stroke.moved) < PAUSE
        {
            self.launch(&stroke, now);
        }
    }

    fn launch(&mut self, stroke: &Stroke, now: Instant) {
        let velocity = stroke.velocity * stroke.gain() + stroke.aligned();
        self.motion = if velocity == MotionVector::zero() {
            Motion::Still
        } else {
            Motion::Coasting {
                velocity,
                last: now,
            }
        };
    }

    // During a quick spin, let the points carry the motion. Labels
    // return as the globe slows or the fingers come to rest.
    pub(super) fn label_opacity(&self, now: Instant) -> f32 {
        let speed = match &self.motion {
            Motion::Still => 0.,
            Motion::Tracking(stroke) => {
                let rest = now
                    .saturating_duration_since(stroke.moved)
                    .saturating_sub(PAUSE);
                (stroke.velocity + stroke.carried(now)).length()
                    * (1. - rest.as_secs_f32() / 0.12).max(0.)
            }
            Motion::Coasting { velocity, .. } => velocity.length(),
        };
        let t = ((1.8 - speed) / 1.35).clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    // Turns by a velocity that decays, and returns the fraction left of it.
    fn glide(&mut self, velocity: MotionVector, dt: Duration) -> f32 {
        let keep = (-dt.as_secs_f32() / DECAY_SECONDS).exp();
        self.rotate(velocity * (DECAY_SECONDS * (1. - keep)));
        keep
    }

    pub(super) fn advance(&mut self, now: Instant) -> bool {
        match std::mem::take(&mut self.motion) {
            Motion::Still => false,
            Motion::Tracking(mut stroke) => {
                let rested = stroke.moved + PAUSE;
                let until = now.min(rested);
                let dt = until.saturating_duration_since(stroke.last);
                stroke.carry *= self.glide(stroke.carried(until), dt);
                stroke.last = until;
                if now >= rested {
                    if !stroke.phased {
                        // Phase-less wheels don't send Ended. Wait for quiet before coasting.
                        self.launch(&stroke, rested);
                        return self.advance(now);
                    }
                    stroke.carry = MotionVector::zero();
                }
                let turning = !stroke.phased || stroke.carry != MotionVector::zero();
                self.motion = Motion::Tracking(stroke);
                turning || self.label_opacity(now) < 1.
            }
            Motion::Coasting { velocity, last } => {
                let velocity = velocity * self.glide(velocity, now.saturating_duration_since(last));
                if velocity.length() < 0.025 {
                    return false;
                }
                self.motion = Motion::Coasting {
                    velocity,
                    last: now,
                };
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Orbit, TOP_SPEED, TouchPhase, Vector2D, Vector3D};
    use std::time::{Duration, Instant};

    fn flick(now: Instant) -> Orbit {
        let mut state = Orbit::facing(0., 0.);
        state.track(Vector2D::new(0.15, 0.05), TouchPhase::Started, now);
        state.track(Vector2D::new(0.13, 0.04), TouchPhase::Moved, now);
        state.track(Vector2D::zero(), TouchPhase::Ended, now);
        state
    }

    #[test]
    fn a_flick_coasts_by_elapsed_time_and_comes_to_rest() {
        let start = Instant::now();
        let mut many = flick(start);
        let mut single = flick(start);
        let front = Vector3D::new(0., 0., 1.);
        let initial = many.orientation.transform_vector3d(front);
        for i in 1..=120 {
            assert!(many.advance(start + Duration::from_millis(i * 8)));
        }
        let later = start + Duration::from_millis(960);
        assert!(single.advance(later));
        let end = many.orientation.transform_vector3d(front);
        assert!((initial - end).length() > 0.2);
        assert!((single.orientation.transform_vector3d(front) - end).length() < 0.0001);
        assert!(!many.advance(start + Duration::from_secs(13)));
        let final_orientation = many.orientation;
        assert!(!many.advance(start + Duration::from_secs(14)));
        assert_eq!(many.orientation, final_orientation);
    }

    #[test]
    fn resting_fingers_brake_and_a_paused_or_cancelled_gesture_does_not_throw() {
        let start = Instant::now();
        for phase in [TouchPhase::Ended, TouchPhase::Cancelled] {
            let mut state = flick(start);
            state.track(Vector2D::zero(), TouchPhase::Started, start);
            state.advance(start + Duration::from_millis(50));
            let caught = state.orientation;
            assert!(!state.advance(start + Duration::from_millis(100)));
            assert_eq!(state.orientation, caught);
            state.track(
                Vector2D::new(-0.12, 0.),
                TouchPhase::Moved,
                start + Duration::from_millis(110),
            );
            let held = state.orientation;
            let delay = if phase == TouchPhase::Ended { 280 } else { 120 };
            state.track(
                Vector2D::zero(),
                phase,
                start + Duration::from_millis(delay),
            );
            assert!(!state.advance(start + Duration::from_secs(2)));
            assert_eq!(state.orientation, held);
        }
    }

    #[test]
    fn horizontal_motion_stays_horizontal_after_a_vertical_half_turn() {
        let mut orbit = Orbit::facing(0., 0.);
        orbit.rotate(Vector2D::new(0., std::f32::consts::PI));
        let front = orbit
            .orientation
            .inverse()
            .transform_vector3d(Vector3D::new(0., 0., 1.));
        orbit.rotate(Vector2D::new(0.2, 0.));
        let point = orbit.orientation.transform_vector3d(front);
        assert!(point.x > 0.19 && point.y.abs() < 0.00001);
    }

    // How far `b` is turned from `a`, in radians.
    fn turned(a: &Orbit, b: &Orbit) -> f32 {
        let q = a.orientation.inverse().then(&b.orientation);
        2. * Vector3D::new(q.i, q.j, q.k).length().min(1.).asin()
    }

    struct Trackpad {
        orbit: Orbit,
        start: Instant,
        ms: u64,
        // Radians per second, once per 60 Hz frame.
        speeds: Vec<f32>,
    }

    impl Trackpad {
        fn new() -> Self {
            Self {
                orbit: Orbit::facing(0., 0.),
                start: Instant::now(),
                ms: 0,
                speeds: Vec::new(),
            }
        }

        fn send(&mut self, delta: Vector2D<f32>, phase: TouchPhase) {
            let now = self.start + Duration::from_millis(self.ms);
            self.orbit.track(delta, phase, now);
        }

        // Input arrives every 8 ms, and every second one is drawn.
        fn run(&mut self, ms: u64, velocity: Vector2D<f32>) {
            for _ in 0..ms / 16 {
                let before = Orbit {
                    orientation: self.orbit.orientation,
                    ..Orbit::facing(0., 0.)
                };
                for _ in 0..2 {
                    self.ms += 8;
                    if velocity != Vector2D::zero() {
                        self.send(velocity * 0.008, TouchPhase::Moved);
                    }
                }
                self.orbit
                    .advance(self.start + Duration::from_millis(self.ms));
                self.speeds.push(turned(&before, &self.orbit) / 0.016);
            }
        }

        // macOS reports fingers landing and then moving as two starts.
        fn stroke(&mut self, velocity: Vector2D<f32>) {
            self.send(Vector2D::zero(), TouchPhase::Started);
            self.run(16, Vector2D::zero());
            self.send(velocity * 0.008, TouchPhase::Started);
            self.run(128, velocity);
            self.send(Vector2D::zero(), TouchPhase::Ended);
        }
    }

    #[test]
    fn repeated_strokes_build_speed_without_a_hitch_up_to_a_limit() {
        for direction in [Vector2D::new(4., 0.), Vector2D::new(-2., 3.)] {
            let mut pad = Trackpad::new();
            let mut peaks = Vec::new();
            for _ in 0..10 {
                pad.stroke(direction);
                let released = pad.speeds.len();
                pad.run(160, Vector2D::zero());
                peaks.push(pad.speeds[released]);
            }
            assert!(peaks[1] > peaks[0] * 1.6, "{peaks:?}");
            assert!(peaks[2] > peaks[0] * 2.2, "{peaks:?}");
            assert!(peaks.iter().all(|&p| p <= TOP_SPEED), "{peaks:?}");
            assert!((peaks[9] - peaks[8]).abs() < 0.1, "{peaks:?}");
            // After the first stroke, landing fingers never slow the globe visibly.
            for pair in pad.speeds[1..].windows(2) {
                assert!(pair[1] > pair[0] * 0.8, "{pair:?}");
            }
        }
    }

    #[test]
    fn a_wheel_without_phases_builds_speed_too() {
        let mut pad = Trackpad::new();
        let mut peaks = Vec::new();
        for _ in 0..4 {
            pad.run(96, Vector2D::new(0., 3.));
            pad.run(192, Vector2D::zero());
            peaks.push(*pad.speeds.last().unwrap());
        }
        assert!(peaks.is_sorted_by(|a, b| a < b), "{peaks:?}");
        assert!(peaks[3] > peaks[0] * 2., "{peaks:?}");
    }

    #[test]
    fn slow_opposing_and_sideways_strokes_drop_the_old_spin() {
        for (next, coasts) in [
            (Vector2D::new(0.3, 0.), false),
            (Vector2D::new(-4., 0.), true),
            (Vector2D::new(0., 4.), true),
        ] {
            let mut pad = Trackpad::new();
            pad.stroke(Vector2D::new(4., 0.));
            pad.stroke(Vector2D::new(4., 0.));
            pad.stroke(next);
            let released = pad.speeds.len();
            pad.run(160, Vector2D::zero());
            let speed = pad.speeds[released];
            assert_eq!(speed > 0.1, coasts, "{next:?}: {speed}");
            assert!(speed < 4.1, "{next:?}: {speed}");
        }
    }
}
