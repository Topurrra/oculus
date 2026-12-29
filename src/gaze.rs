// SPDX-License-Identifier: GPL-3.0-only
//! Screen-space gaze estimation for a single, consenting user.
//!
//! Adapted from the calibration approach in NativeSensors/EyeGestures V4 (GPLv3):
//! https://github.com/NativeSensors/EyeGestures/tree/main/engine/src
//! Oculus uses explicitly confirmed targets, bounded fitting, held-out validation
//! and a time-based filter instead of learning the label of every incoming frame.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

type Point = [f64; 2];
type Features = [f64; 4];
const TRAIN: [Point; 9] = [
    [0.50, 0.50],
    [0.15, 0.16],
    [0.85, 0.84],
    [0.15, 0.84],
    [0.85, 0.16],
    [0.50, 0.16],
    [0.15, 0.50],
    [0.50, 0.84],
    [0.85, 0.50],
];
const CHECK: [Point; 3] = [[0.31, 0.68], [0.69, 0.31], [0.65, 0.69]];
const WINDOW: Duration = Duration::from_millis(360);
const FRESH: Duration = Duration::from_millis(250);
const REACQUIRE: Duration = Duration::from_millis(140);
const LONG_LOSS: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy)]
pub struct GazeSample {
    /// Local physical pixels, not OS-global or logical/DPI-scaled coordinates.
    pub x: f64,
    pub y: f64,
    /// Quality heuristic, NOT a calibrated probability or permission to click.
    pub confidence: f64,
    pub calibrating: bool,
}

#[derive(Clone, Copy)]
struct Observation {
    features: Features,
    span: f64,
    quality: f64,
}
#[derive(Clone, Copy)]
struct Anchor {
    f: Features,
    point: Point,
    span: f64,
}
struct Fit {
    mean: Features,
    scale: Features,
    weights: [[f64; 2]; 5],
    span: f64,
    lo: Features,
    hi: Features,
}

fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}
fn valid_size(w: f64, h: f64) -> bool {
    w.is_finite() && h.is_finite() && w >= 2.0 && h >= 2.0 && w <= 131072.0 && h <= 131072.0
}

// MediaPipe's normalized Face Landmarker ordering, *including* the iris points.
// Derive pupil position in a local eye frame so small head roll and changing
// camera distance do not produce an equal change in the predicted gaze.
fn eye(
    lm: &[Point],
    a: usize,
    b: usize,
    top: usize,
    bottom: usize,
    iris: usize,
) -> Option<(Point, f64)> {
    let (a, b) = if lm[a][0] <= lm[b][0] {
        (lm[a], lm[b])
    } else {
        (lm[b], lm[a])
    };
    let w = distance(a, b);
    if !(0.012..=0.36).contains(&w) {
        return None;
    }
    let u = [(b[0] - a[0]) / w, (b[1] - a[1]) / w];
    let v = [-u[1], u[0]];
    let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
    let d = [lm[iris][0] - mid[0], lm[iris][1] - mid[1]];
    let xy = [
        (d[0] * u[0] + d[1] * u[1]) / w,
        (d[0] * v[0] + d[1] * v[1]) / w,
    ];
    let aperture =
        (((lm[bottom][0] - lm[top][0]) * v[0] + (lm[bottom][1] - lm[top][1]) * v[1]) / w).abs();
    if !(0.075..=1.10).contains(&aperture) || xy[0].abs() > 0.70 || xy[1].abs() > 0.56 {
        return None;
    }
    Some((xy, ((aperture - 0.075) / 0.12).clamp(0.0, 1.0)))
}

fn observe(lm: &[Point]) -> Option<Observation> {
    if lm.len() != 478
        || !lm.iter().all(|p| {
            p.iter()
                .all(|v| v.is_finite() && (-0.45..=1.45).contains(v))
        })
    {
        return None;
    }
    let (l, ql) = eye(lm, 33, 133, 159, 145, 468)?;
    let (r, qr) = eye(lm, 362, 263, 386, 374, 473)?;
    let span = distance(lm[33], lm[263]);
    if !(0.06..=0.90).contains(&span) {
        return None;
    }
    let h = [
        (lm[33][0] + lm[263][0]) * 0.5,
        (lm[33][1] + lm[263][1]) * 0.5,
    ];
    let disagreement = distance(l, r);
    if disagreement > 0.52 {
        return None;
    }
    let q = ql.min(qr) * (1.0 - (disagreement / 0.75).powi(2)).clamp(0.0, 1.0);
    if q < 0.20 {
        return None;
    }
    Some(Observation {
        features: [(l[0] + r[0]) * 0.5, (l[1] + r[1]) * 0.5, h[0], h[1]],
        span,
        quality: q,
    })
}

impl Fit {
    fn from_anchors(a: &[Anchor]) -> Option<Self> {
        if a.len() != TRAIN.len() {
            return None;
        }
        let n = a.len() as f64;
        let mut mean = [0.0; 4];
        let mut scale = [0.0; 4];
        let mut lo = [f64::INFINITY; 4];
        let mut hi = [f64::NEG_INFINITY; 4];
        let mut span = 0.0;
        for s in a {
            span += s.span / n;
            for j in 0..4 {
                mean[j] += s.f[j] / n;
                lo[j] = lo[j].min(s.f[j]);
                hi[j] = hi[j].max(s.f[j]);
            }
        }
        for s in a {
            for j in 0..4 {
                scale[j] += (s.f[j] - mean[j]).powi(2) / n;
            }
        }
        for j in 0..4 {
            // Do not amplify a nearly constant head-position feature.
            scale[j] = scale[j].sqrt().max(if j < 2 { 0.012 } else { 0.045 });
        }
        // One shared 5x5 ridge system with two right-hand sides: O(1) storage
        // and exactly one fit for the whole calibration, never one fit per frame.
        let mut m = [[0.0; 7]; 5];
        for s in a {
            let mut z = [1.0; 5];
            for j in 0..4 {
                z[j + 1] = (s.f[j] - mean[j]) / scale[j];
            }
            for i in 0..5 {
                for j in 0..5 {
                    m[i][j] += z[i] * z[j];
                }
                for k in 0..2 {
                    m[i][5 + k] += z[i] * s.point[k];
                }
            }
        }
        for j in 1..5 {
            m[j][j] += if j <= 2 { 0.08 } else { 0.55 };
        }
        for k in 0..5 {
            let mut p = k;
            for i in k + 1..5 {
                if m[i][k].abs() > m[p][k].abs() {
                    p = i;
                }
            }
            if m[p][k].abs() < 1e-10 || !m[p][k].is_finite() {
                return None;
            }
            m.swap(k, p);
            let div = m[k][k];
            for j in k..7 {
                m[k][j] /= div;
            }
            let pivot = m[k];
            for i in 0..5 {
                if i != k {
                    let f = m[i][k];
                    for j in k..7 {
                        m[i][j] -= f * pivot[j];
                    }
                }
            }
        }
        let weights = std::array::from_fn(|i| [m[i][5], m[i][6]]);
        if !weights.iter().flatten().all(|x| x.is_finite()) {
            return None;
        }
        Some(Self {
            mean,
            scale,
            weights,
            span,
            lo,
            hi,
        })
    }
    fn predict(&self, f: Features) -> Point {
        let mut p = self.weights[0];
        for j in 0..4 {
            let z = (f[j] - self.mean[j]) / self.scale[j];
            for k in 0..2 {
                p[k] += self.weights[j + 1][k] * z;
            }
        }
        p
    }
    fn in_envelope(&self, o: Observation) -> bool {
        let span = o.span / self.span;
        (0.72..=1.36).contains(&span)
            && (0..4).all(|j| {
                let pad = if j < 2 {
                    (self.hi[j] - self.lo[j]).max(0.035) * 0.8
                } else {
                    0.065
                };
                o.features[j] >= self.lo[j] - pad && o.features[j] <= self.hi[j] + pad
            })
    }
}

pub struct GazeTracker {
    width: f64,
    height: f64,
    anchors: Vec<Anchor>,
    checks: usize,
    check_errors: [f64; 3],
    failed_checks: u8,
    fit: Option<Fit>,
    ready: bool,
    recent: VecDeque<(Instant, Observation)>,
    last_frame: Option<Instant>,
    last_good: Option<Instant>,
    reacquired: Option<Instant>,
    filtered: Option<(Instant, Point)>,
    velocity: f64,
    message: &'static str,
}

impl GazeTracker {
    pub fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            anchors: Vec::with_capacity(9),
            checks: 0,
            check_errors: [0.0; 3],
            failed_checks: 0,
            fit: None,
            ready: false,
            recent: VecDeque::with_capacity(49),
            last_frame: None,
            last_good: None,
            reacquired: None,
            filtered: None,
            velocity: 0.0,
            message: "Look at the calibration target; confirm when ready.",
        }
    }
    pub fn resize(&mut self, width: f64, height: f64) {
        if self.width != width || self.height != height {
            *self = Self::new(width, height);
        }
    }
    pub fn reset(&mut self) {
        *self = Self::new(self.width, self.height);
    }
    pub fn status(&self) -> &'static str {
        self.message
    }
    pub fn is_calibrated(&self) -> bool {
        self.ready
    }
    fn target(&self) -> Option<Point> {
        if self.ready || !valid_size(self.width, self.height) {
            None
        } else if self.anchors.len() < TRAIN.len() {
            Some(TRAIN[self.anchors.len()])
        } else {
            CHECK.get(self.checks).copied()
        }
    }
    fn pixel(&self, p: Point) -> Point {
        [p[0] * (self.width - 1.0), p[1] * (self.height - 1.0)]
    }
    pub fn calibration_target(&self) -> Option<Point> {
        self.target().map(|p| self.pixel(p))
    }
    fn disarm_tracking(&mut self) {
        self.recent.clear();
        self.filtered = None;
        self.velocity = 0.0;
        self.reacquired = None;
    }

    /// Submit frame capture time (not UI delivery time). Empty slice means no
    /// tracked face. Stream shape must be 478 normalized, unmirrored xy points;
    /// calibration and live tracking must use the same coordinate convention.
    pub fn process(&mut self, landmarks: &[Point], now: Instant) -> Option<GazeSample> {
        if !valid_size(self.width, self.height) {
            self.disarm_tracking();
            self.message = "Invalid display geometry.";
            return None;
        }
        if self.last_frame.is_some_and(|t| now <= t) {
            self.disarm_tracking();
            self.message = "Waiting for a new camera frame.";
            return None;
        }
        if Instant::now()
            .checked_duration_since(now)
            .is_some_and(|age| age > FRESH)
        {
            self.disarm_tracking();
            self.message = "Stale camera frame; input paused.";
            return None;
        }
        if self
            .last_good
            .is_some_and(|t| now.saturating_duration_since(t) > LONG_LOSS)
        {
            self.reset();
            self.message = "Tracking was lost; recalibrate to resume.";
        } else if self
            .last_good
            .is_some_and(|t| now.saturating_duration_since(t) > FRESH)
        {
            self.disarm_tracking();
        }
        self.last_frame = Some(now);
        let Some(obs) = observe(landmarks) else {
            self.disarm_tracking();
            self.message = "Face or eyes unavailable; input paused.";
            return None;
        };
        self.last_good = Some(now);
        let since = *self.reacquired.get_or_insert(now);
        if !self.ready {
            while self.recent.len() >= 48
                || self
                    .recent
                    .front()
                    .is_some_and(|(t, _)| now.saturating_duration_since(*t) > WINDOW)
            {
                self.recent.pop_front();
            }
            self.recent.push_back((now, obs));
            let t = self.calibration_target()?;
            self.message = if self.anchors.len() < TRAIN.len() {
                "Calibration: look at the target and confirm."
            } else {
                "Validation: look at the new target and confirm."
            };
            // Position here is the DISPLAYED TARGET, not a prediction. A
            // calibrating sample must NEVER be used for target activation.
            return Some(GazeSample {
                x: t[0],
                y: t[1],
                confidence: 0.0,
                calibrating: true,
            });
        }
        let fit = self.fit.as_ref()?;
        if !fit.in_envelope(obs) {
            self.disarm_tracking();
            self.message = "Outside calibrated pose; reposition or recalibrate.";
            return None;
        }
        if now.saturating_duration_since(since) < REACQUIRE {
            self.message = "Reacquiring gaze.";
            return None;
        }
        let raw = fit.predict(obs.features);
        if !raw
            .iter()
            .all(|v| v.is_finite() && (-0.14..=1.14).contains(v))
        {
            self.disarm_tracking();
            self.message = "Off-screen gaze; input paused.";
            return None;
        }
        let raw = [raw[0].clamp(0.0, 1.0), raw[1].clamp(0.0, 1.0)];
        let point = if let Some((prev, p)) = self.filtered {
            let dt = now
                .saturating_duration_since(prev)
                .as_secs_f64()
                .clamp(0.001, 0.25);
            let speed = (distance(raw, p) / dt).min(12.0);
            self.velocity += (1.0 - (-dt * 15.0).exp()) * (speed - self.velocity);
            let cutoff = (1.8 + 5.5 * self.velocity).clamp(1.8, 17.0);
            let alpha = 1.0 - (-std::f64::consts::TAU * cutoff * dt).exp();
            [
                p[0] + alpha * (raw[0] - p[0]),
                p[1] + alpha * (raw[1] - p[1]),
            ]
        } else {
            raw
        };
        self.filtered = Some((now, point));
        let avg = self.check_errors.iter().sum::<f64>() / CHECK.len() as f64;
        let confidence = ((1.0 - 1.55 * avg) * obs.quality).clamp(0.0, 0.98);
        self.message = "Tracking.";
        let p = self.pixel(point);
        Some(GazeSample {
            x: p[0],
            y: p[1],
            confidence,
            calibrating: false,
        })
    }

    /// Accept only a fresh, stable window at the explicitly displayed target.
    /// Returns false if no label was accepted (including validation failure).
    pub fn confirm_calibration(&mut self) -> bool {
        let Some(target) = self.target() else {
            return false;
        };
        let Some(&(newest, _)) = self.recent.back() else {
            self.message = "No valid face sample.";
            return false;
        };
        let oldest = self.recent.front().unwrap().0;
        if !Instant::now()
            .checked_duration_since(newest)
            .is_some_and(|v| v <= FRESH)
            || self.recent.len() < 4
            || newest.saturating_duration_since(oldest) < Duration::from_millis(160)
        {
            self.message = "Hold gaze briefly before confirming.";
            return false;
        }
        let n = self.recent.len() as f64;
        let mut f = [0.0; 4];
        let mut span = 0.0;
        for (_, s) in &self.recent {
            for j in 0..4 {
                f[j] += s.features[j] / n;
            }
            span += s.span / n;
        }
        if self.recent.iter().any(|(_, s)| {
            s.quality < 0.35
                || (0..4).any(|j| (s.features[j] - f[j]).abs() > if j < 2 { 0.052 } else { 0.020 })
        }) {
            self.message = "Gaze or head moved. Hold still and confirm again.";
            return false;
        }
        self.recent.clear();
        if self.anchors.len() < TRAIN.len() {
            self.anchors.push(Anchor {
                f,
                point: target,
                span,
            });
            if self.anchors.len() == TRAIN.len() {
                self.fit = Fit::from_anchors(&self.anchors);
                if self.fit.is_none() {
                    self.reset();
                    self.message = "Could not fit calibration; start again.";
                    return false;
                }
            }
            self.message = "Target recorded.";
            return true;
        }
        let Some(fit) = self.fit.as_ref() else {
            return false;
        };
        // Maximum held-out error as a fraction of display diagonal. This is
        // only a coarse acquisition gate; operating on small targets still
        // requires disambiguation and explicit confirmation by the host.
        let prediction = fit.predict(f);
        let error =
            distance(self.pixel(prediction), self.pixel(target)) / self.width.hypot(self.height);
        if !error.is_finite() || error > 0.12 {
            self.failed_checks = self.failed_checks.saturating_add(1);
            if self.failed_checks >= 2 {
                self.reset();
                self.message = "Validation failed twice. Recalibrate.";
            } else {
                self.message = "Validation missed. Hold target and confirm again.";
            }
            return false;
        }
        self.failed_checks = 0;
        self.check_errors[self.checks] = error;
        self.checks += 1;
        if self.checks == CHECK.len() {
            self.ready = true;
            self.disarm_tracking();
            self.message = "Calibration complete.";
        } else {
            self.message = "Validation target recorded.";
        }
        true
    }
}
