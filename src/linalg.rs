//! 最小三维线性代数（f64 计算，f32 上传 GPU）。
//!
//! 世界坐标单位 AU。刻意不引 glam：本项目只需要 look_at / 透视投影 /
//! 向量点积叉乘这几样，手写 150 行比多一条依赖更可控。

#![allow(clippy::too_many_arguments)]

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub const Z: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 1.0,
    };
    pub const X: Self = Self {
        x: 1.0,
        y: 0.0,
        z: 0.0,
    };

    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    #[allow(dead_code)]
    pub fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    pub fn to_f32(self) -> [f32; 3] {
        [self.x as f32, self.y as f32, self.z as f32]
    }

    pub fn dot(self, o: Self) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Self) -> Self {
        Self {
            x: self.y * o.z - self.z * o.y,
            y: self.z * o.x - self.x * o.z,
            z: self.x * o.y - self.y * o.x,
        }
    }

    pub fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    pub fn normalized(self) -> Self {
        let l = self.length();
        if l > 0.0 {
            Self {
                x: self.x / l,
                y: self.y / l,
                z: self.z / l,
            }
        } else {
            Self::ZERO
        }
    }

    pub fn distance(self, o: Self) -> f64 {
        (self - o).length()
    }
}

impl std::ops::Add for Vec3 {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl std::ops::Sub for Vec3 {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl std::ops::Mul<f64> for Vec3 {
    type Output = Self;
    fn mul(self, s: f64) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
}

impl std::ops::Neg for Vec3 {
    type Output = Self;
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

/// 列主序 4×4 矩阵（与 GPU 一致）。
#[derive(Clone, Copy, Debug)]
pub struct Mat4 {
    pub m: [f64; 16],
}

impl Mat4 {
    #[allow(dead_code)]
    pub const IDENTITY: Self = Self {
        m: [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ],
    };

    pub fn to_cols_f32(self) -> [[f32; 4]; 4] {
        [
            [
                self.m[0] as f32,
                self.m[1] as f32,
                self.m[2] as f32,
                self.m[3] as f32,
            ],
            [
                self.m[4] as f32,
                self.m[5] as f32,
                self.m[6] as f32,
                self.m[7] as f32,
            ],
            [
                self.m[8] as f32,
                self.m[9] as f32,
                self.m[10] as f32,
                self.m[11] as f32,
            ],
            [
                self.m[12] as f32,
                self.m[13] as f32,
                self.m[14] as f32,
                self.m[15] as f32,
            ],
        ]
    }

    #[cfg(test)]
    pub fn transform_point(self, p: Vec3) -> Vec3 {
        let [x, y, z, w] = self.transform_point4(p);
        if w.abs() > 1e-30 {
            Vec3::new(x / w, y / w, z / w)
        } else {
            Vec3::new(x, y, z)
        }
    }

    // 齐次变换：返回 `[x, y, z, w]`，**不做 w 除**。
    //
    // 透视投影下 `w` 就是「沿视线的深度」（本项目 `perspective` 的第四行是 `-1`）。
    // 判"点在相机前还是后"只能看 `w` 的符号：一旦除掉 `w`，负号会同时翻转 x/y/z，
    // 相机后方的点反而落到屏内的镜像位置，`z` 也挤到 1 附近，看着完全合法。
    //
    // 只在测试里保留 `transform_point`（除 w 版本），业务代码一律用这个自判 w。
    pub fn transform_point4(self, p: Vec3) -> [f64; 4] {
        let m = &self.m;
        [
            m[0] * p.x + m[4] * p.y + m[8] * p.z + m[12],
            m[1] * p.x + m[5] * p.y + m[9] * p.z + m[13],
            m[2] * p.x + m[6] * p.y + m[10] * p.z + m[14],
            m[3] * p.x + m[7] * p.y + m[11] * p.z + m[15],
        ]
    }

    /// 视图矩阵：把 eye 映射到原点，`up` 为世界上方向（默认黄道北）。
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let f = (target - eye).normalized(); // 前
        let s = f.cross(up).normalized(); // 右
        let u = s.cross(f); // 上
        Self {
            m: [
                s.x,
                u.x,
                -f.x,
                0.0,
                s.y,
                u.y,
                -f.y,
                0.0,
                s.z,
                u.z,
                -f.z,
                0.0,
                -s.dot(eye),
                -u.dot(eye),
                f.dot(eye),
                1.0,
            ],
        }
    }

    /// 右手系透视投影，深度映射到 [0, 1]（wgpu 惯例）。
    pub fn perspective(fov_y: f64, aspect: f64, near: f64, far: f64) -> Self {
        let t = (fov_y * 0.5).tan();
        let f = 1.0 / t;
        let nf = 1.0 / (near - far);
        Self {
            m: [
                f / aspect,
                0.0,
                0.0,
                0.0,
                0.0,
                f,
                0.0,
                0.0,
                0.0,
                0.0,
                far * nf,
                -1.0,
                0.0,
                0.0,
                far * near * nf,
                0.0,
            ],
        }
    }
}

/// 矩阵乘法（右乘：`self * o` 先应用 `o` 再应用 `self`）。
impl std::ops::Mul for Mat4 {
    type Output = Self;

    fn mul(self, o: Self) -> Self {
        let a = &self.m;
        let b = &o.m;
        let mut m = [0.0; 16];
        for (col, item) in m.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            for row in 0..4 {
                item[row] = a[row] * b[col * 4]
                    + a[4 + row] * b[col * 4 + 1]
                    + a[8 + row] * b[col * 4 + 2]
                    + a[12 + row] * b[col * 4 + 3];
            }
        }
        Self { m }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn look_at_places_eye_at_origin() {
        let eye = Vec3::new(3.0, 4.0, 5.0);
        let v = Mat4::look_at(eye, Vec3::ZERO, Vec3::Z);
        let p = v.transform_point(eye);
        assert!(p.length() < 1e-9, "{p:?}");
    }

    #[test]
    fn perspective_maps_near_far() {
        let p = Mat4::perspective(1.0, 1.0, 0.1, 100.0);
        let near = p.transform_point(Vec3::new(0.0, 0.0, -0.1));
        let far = p.transform_point(Vec3::new(0.0, 0.0, -100.0));
        // NDC z：near→0，far→1
        assert!((near.z - 0.0).abs() < 1e-6, "near.z={}", near.z);
        assert!((far.z - 1.0).abs() < 1e-3, "far.z={}", far.z);
    }

    #[test]
    fn mat_mul_identity() {
        let m = Mat4::look_at(Vec3::new(1.0, 2.0, 3.0), Vec3::ZERO, Vec3::Z);
        let i = m * Mat4::IDENTITY;
        for (a, b) in m.m.iter().zip(i.m.iter()) {
            assert!((a - b).abs() < 1e-12);
        }
    }

    #[test]
    fn cross_right_handed() {
        let c = Vec3::new(1.0, 0.0, 0.0).cross(Vec3::new(0.0, 1.0, 0.0));
        assert!((c - Vec3::Z).length() < 1e-12);
    }
}
