//! The panel's status sphere, drawn as a real lit 3D mesh with egui (no extra
//! GPU dependency). Plain and matte by default; glow and orbit rings exist for
//! the `decor` variant.

use eframe::egui::{Color32, Mesh, Painter, Pos2, Shape, Stroke, Vec2};

/// What the orb shows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OrbState {
    Idle,
    Busy,
    Live,
    Error,
}

#[derive(Clone, Copy)]
struct V3 {
    x: f32,
    y: f32,
    z: f32,
}

impl V3 {
    fn new(x: f32, y: f32, z: f32) -> Self {
        V3 { x, y, z }
    }
    fn dot(self, o: V3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    fn norm(self) -> V3 {
        let l = self.dot(self).sqrt().max(1e-6);
        V3::new(self.x / l, self.y / l, self.z / l)
    }
    /// Yaw about Y, then tilt about X.
    fn rot(self, yaw: f32, tilt: f32) -> V3 {
        let (s, c) = yaw.sin_cos();
        let v = V3::new(c * self.x + s * self.z, self.y, -s * self.x + c * self.z);
        let (s, c) = tilt.sin_cos();
        V3::new(v.x, c * v.y - s * v.z, s * v.y + c * v.z)
    }
}

/// Perspective projection of a point on/around the unit sphere (+z towards the viewer).
fn project(p: V3, center: Pos2, radius: f32) -> Pos2 {
    const CAM: f32 = 3.2;
    let k = (CAM - 1.0) / (CAM - p.z);
    center + Vec2::new(p.x, -p.y) * radius * k
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

fn scale(c: Color32, k: f32) -> Color32 {
    let f = |x: u8| (x as f32 * k).clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

/// Soft radial glow: a triangle fan from `inner` colour to transparent.
pub fn glow(p: &Painter, center: Pos2, radius: f32, inner: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(center, inner);
    let n = 48;
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        m.colored_vertex(center + Vec2::angled(a) * radius, Color32::TRANSPARENT);
    }
    for i in 1..=n as u32 {
        m.add_triangle(0, i, i + 1);
    }
    p.add(Shape::mesh(m));
}

fn palette(state: OrbState, accent: Color32) -> (Color32, Color32) {
    match state {
        OrbState::Idle | OrbState::Busy => (accent, Color32::from_rgb(64, 196, 255)),
        OrbState::Live => (Color32::from_rgb(255, 84, 112), Color32::from_rgb(255, 170, 90)),
        OrbState::Error => (Color32::from_rgb(242, 85, 90), Color32::from_rgb(120, 40, 60)),
    }
}

/// A shaded 3D sphere with energy bands and two orbit rings. `t` is seconds.
/// `decor`: glow and orbit rings; off for a plain, matte status sphere.
pub fn orb(p: &Painter, center: Pos2, radius: f32, t: f32, state: OrbState, accent: Color32, decor: bool) {
    let (base, second) = palette(state, accent);
    let speed = match state {
        OrbState::Idle => 0.35,
        OrbState::Busy => 1.6,
        OrbState::Live => 1.0,
        OrbState::Error => 0.15,
    };
    let pulse = match state {
        OrbState::Live => 1.0 + 0.05 * (t * 5.0).sin(),
        OrbState::Busy => 1.0 + 0.025 * (t * 3.0).sin(),
        _ => 1.0,
    };
    let r = radius * pulse;
    let yaw = t * speed;
    let tilt = 0.38;
    let light = V3::new(-0.45, 0.6, 0.75).norm();

    if decor {
        glow(p, center, r * 2.1, base.gamma_multiply(0.22));
    }
    let rings: &[(f32, f32, f32)] = if decor { &[(0.0, 1.45, 1.0), (1.1, 1.7, -0.7)] } else { &[] };
    // Far halves of the rings go behind the sphere.
    for &(phase, rr, dir) in rings {
        ring(p, center, r, rr, yaw * dir + phase, tilt + phase * 0.6, second, false);
    }

    // UV sphere, back faces culled (stack array avoids per-frame heap alloc).
    const LAT_N: usize = 16;
    const LON_N: usize = 28;
    let mut m = Mesh::default();
    let mut idx = [[None; LON_N + 1]; LAT_N + 1];
    for i in 0..=LAT_N {
        let th = i as f32 / LAT_N as f32 * std::f32::consts::PI;
        for j in 0..=LON_N {
            let ph = j as f32 / LON_N as f32 * std::f32::consts::TAU;
            let local = V3::new(th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin());
            let n = local.rot(yaw, tilt);
            if n.z < -0.25 {
                continue;
            }
            // Surface pattern in the sphere's own frame so the rotation shows.
            let band = ((ph * 3.0 + th * 2.0 + t * 0.8).sin() * (th * 4.0).sin()).abs();
            let surf = mix(scale(base, 0.55), second, band * 0.55);
            let diffuse = n.dot(light).max(0.0);
            let h = V3::new(light.x, light.y, light.z + 1.0).norm();
            let spec = n.dot(h).max(0.0).powf(28.0);
            let rim = (1.0 - n.z.max(0.0)).powf(2.5);
            let mut c = scale(surf, 0.22 + 0.9 * diffuse);
            c = mix(c, second, rim * 0.55);
            c = mix(c, Color32::WHITE, spec * 0.85);
            idx[i][j] = Some(m.vertices.len() as u32);
            m.colored_vertex(project(n, center, r), c);
        }
    }
    for i in 0..LAT_N {
        for j in 0..LON_N {
            if let (Some(a), Some(b), Some(c), Some(d)) = (idx[i][j], idx[i][j + 1], idx[i + 1][j], idx[i + 1][j + 1]) {
                m.add_triangle(a, b, d);
                m.add_triangle(a, d, c);
            }
        }
    }
    p.add(Shape::mesh(m));

    for &(phase, rr, dir) in rings {
        ring(p, center, r, rr, yaw * dir + phase, tilt + phase * 0.6, second, true);
    }
}

/// One orbit ring, near or far half, fading with depth; a bead travels on it.
#[allow(clippy::too_many_arguments)]
fn ring(p: &Painter, center: Pos2, r: f32, rr: f32, yaw: f32, tilt: f32, color: Color32, near: bool) {
    let n = 64;
    let pt = |k: f32| {
        let a = k * std::f32::consts::TAU;
        V3::new(a.cos() * rr, 0.0, a.sin() * rr).rot(yaw * 0.5, tilt + 0.9)
    };
    for k in 0..n {
        let (a, b) = (pt(k as f32 / n as f32), pt((k + 1) as f32 / n as f32));
        let z = (a.z + b.z) / 2.0;
        if (z >= 0.0) != near {
            continue;
        }
        let alpha = 0.25 + 0.55 * ((z / rr + 1.0) / 2.0);
        p.line_segment([project(a, center, r), project(b, center, r)], Stroke::new(1.6_f32, color.gamma_multiply(alpha)));
    }
    let bead = pt(yaw * 0.37);
    if (bead.z >= 0.0) == near {
        let at = project(bead, center, r);
        glow(p, at, r * 0.28, color.gamma_multiply(0.6));
        p.circle_filled(at, (r * 0.07).max(1.5), Color32::WHITE);
    }
}

/// Windows' "Animation effects" setting; off means keep the scene still.
pub fn animations_enabled() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
        let mut on = windows::core::BOOL(1);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        return on.as_bool();
    }
    #[allow(unreachable_code)]
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_keeps_the_sphere_centred_and_near_points_larger() {
        let c = Pos2::new(100.0, 100.0);
        assert_eq!(project(V3::new(0.0, 0.0, 1.0), c, 50.0), c);
        let far = project(V3::new(1.0, 0.0, -0.5), c, 50.0).x - c.x;
        let near = project(V3::new(1.0, 0.0, 0.5), c, 50.0).x - c.x;
        assert!(near > far);
        // A rotation keeps vectors unit length.
        let v = V3::new(0.3, 0.4, 0.866).rot(1.2, 0.4);
        assert!((v.dot(v) - 1.0).abs() < 1e-4);
    }
}
