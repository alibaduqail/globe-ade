//! Direct input rotates about screen axes, even after crossing a pole.
//! After release, integrate exponential drag in seconds rather than frames.
use euclid::{
    Angle,
    default::{Rotation3D, Vector2D, Vector3D},
};
use gpui::TouchPhase;
use std::time::{Duration, Instant};

type MotionVector = Vector2D<f32>;
const PAUSE: Duration = Duration::from_millis(80);
const DECAY_SECONDS: f32 = 1.65;

#[derive(Default)]
enum Motion {
    #[default]
    Still,
    Tracking {
        velocity: MotionVector,
        last: Instant,
        phased: bool,
    },
    Coasting {
        velocity: MotionVector,
        last: Instant,
    },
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
        if phase == TouchPhase::Started {
            self.motion = Motion::Tracking {
                velocity: MotionVector::zero(),
                last: now,
                phased: true,
            };
        }
        if delta != MotionVector::zero() {
            self.rotate(delta);
            let (previous, dt, phased) = match self.motion {
                Motion::Tracking {
                    velocity,
                    last,
                    phased,
                } => {
                    let gap = now.saturating_duration_since(last);
                    let v = if gap > PAUSE || velocity.dot(delta) < 0. {
                        MotionVector::zero()
                    } else {
                        velocity
                    };
                    (v, gap.as_secs_f32().clamp(1. / 120., 1. / 30.), phased)
                }
                _ => (MotionVector::zero(), 1. / 60., false),
            };
            let sample = (delta / dt).with_max_length(8.);
            let velocity = previous.lerp(sample, 1. - (-dt / 0.035).exp());
            self.motion = Motion::Tracking {
                last: now,
                velocity,
                phased,
            };
        }
        if phase == TouchPhase::Ended {
            if let Motion::Tracking { velocity, last, .. } = self.motion
                && now.saturating_duration_since(last) < PAUSE
            {
                self.launch(velocity, now);
            } else {
                self.stop();
            }
        }
    }

    fn launch(&mut self, velocity: MotionVector, now: Instant) {
        // Let slow, deliberate adjustments land exactly where they end.
        let gain = ((velocity.length() - 0.42) / 1.1).clamp(0., 1.);
        if gain == 0. {
            self.stop()
        } else {
            self.motion = Motion::Coasting {
                velocity: velocity * gain,
                last: now,
            };
        }
    }

    // During a quick spin, let the points carry the motion. Labels
    // return as the globe slows or the fingers come to rest.
    pub(super) fn label_opacity(&self, now: Instant) -> f32 {
        let speed = match self.motion {
            Motion::Still => 0.,
            Motion::Tracking { velocity, last, .. } => {
                velocity.length()
                    * (1.
                        - now
                            .saturating_duration_since(last)
                            .saturating_sub(PAUSE)
                            .as_secs_f32()
                            / 0.12)
                        .max(0.)
            }
            Motion::Coasting { velocity, .. } => velocity.length(),
        };
        let t = ((1.8 - speed) / 1.35).clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    pub(super) fn advance(&mut self, now: Instant) -> bool {
        match self.motion {
            Motion::Still => false,
            Motion::Tracking { phased: true, .. } => self.label_opacity(now) < 1.,
            Motion::Tracking {
                velocity,
                last,
                phased: false,
            } => {
                // Phase-less wheels don't send Ended. Wait for quiet before coasting.
                if now.saturating_duration_since(last) >= PAUSE {
                    self.launch(velocity, last + PAUSE);
                    return self.advance(now);
                }
                true
            }
            Motion::Coasting { velocity, last } => {
                let dt = now.saturating_duration_since(last).as_secs_f32();
                let keep = (-dt / DECAY_SECONDS).exp();
                self.rotate(velocity * (DECAY_SECONDS * (1. - keep)));
                let velocity = velocity * keep;
                if velocity.length() < 0.025 {
                    self.stop();
                    false
                } else {
                    self.motion = Motion::Coasting {
                        last: now,
                        velocity,
                    };
                    true
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Orbit, TouchPhase, Vector2D, Vector3D};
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
    fn touch_brakes_and_a_paused_or_cancelled_gesture_does_not_throw() {
        let start = Instant::now();
        for phase in [TouchPhase::Ended, TouchPhase::Cancelled] {
            let mut state = flick(start);
            state.track(Vector2D::zero(), TouchPhase::Started, start);
            let caught = state.orientation;
            assert!(!state.advance(start + Duration::from_millis(18)));
            assert_eq!(state.orientation, caught);
            state.track(
                Vector2D::new(-0.12, 0.),
                TouchPhase::Moved,
                start + Duration::from_millis(30),
            );
            let held = state.orientation;
            let delay = if phase == TouchPhase::Ended { 200 } else { 40 };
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
}
