//! 黄道 / 赤道 / 银道 / 地平四套坐标的换算（「银河四季」演示的数学层）。
//!
//! 这一层不碰 egui、不碰 wgpu：只把「黄道面与银道面夹角 60.19°」这件事变成
//! 可以直接画的数——太阳的黄经与银纬、银心与反银心的地平高度、银河带在
//! 天球上的走向。UI 只负责把这些数画成图（见 [`crate::galaxy_view`]）。
//!
//! 约定：
//! - 所有角度对外都是**度**，银经 `l` 从银心方向起算、向北银极逆时针增加，
//!   银纬 `b` 向北银极为正；
//! - 地平坐标 `az` 自正北起算、向东为正（0°=北，90°=东，180°=南，270°=西），
//!   `alt` 为地平高度；
//! - 历元 J2000，忽略岁差、章动、光行差与大气折射——演示级精度，
//!   与 `world.rs` 的 Kepler 近似同一档（roadmap C3 的「示意级」口径）。

/// 黄道面与银道面的夹角（度）。
///
/// 等价说法：银河北极的黄纬是 +29.81°，`90° − 29.81° = 60.19°`。
pub const PLANE_ANGLE_DEG: f64 = 60.19;

/// 黄赤交角（度，J2000）。
pub const OBLIQUITY_DEG: f64 = 23.439_291_1;

/// 银河北极的黄经（度）。银道面与黄道面的交线因此正好落在黄经 90° / 270°。
pub const GAL_POLE_ECL_LON_DEG: f64 = 180.0;

/// 银心方向的黄经（度）。
pub const GAL_CENTER_ECL_LON_DEG: f64 = 266.85;

/// 银心方向的黄纬（度）：银心在黄道面以南，所以银道面是「北高南低」地斜切黄道。
pub const GAL_CENTER_ECL_LAT_DEG: f64 = -5.54;

/// 银道面与黄道面交线在银道坐标里的位置（度，银经）：银心附近 6.34°，
/// 另一端 186.34°（反银心附近）。
pub const NODE_GAL_LON_DEG: f64 = 6.34;

/// 太阳到银道面的高度（pc，北侧为正）。
pub const SUN_Z_PC: f64 = 20.8;

/// 太阳到银心的距离（pc）。
pub const SUN_R_PC: f64 = 8178.0;

/// 1 pc 折合多少 AU（用于把地球 1 AU 的摆动和 20.8 pc 的高度放在一起比）。
pub const AU_PER_PC: f64 = 206_264.8;

/// 演示用的年份（非闰年）。
pub const DEMO_YEAR: i32 = 2026;

/// 观测点：上海（纬度 / 东经，度）。
pub const OBS_LAT_DEG: f64 = 31.23;
pub const OBS_LON_DEG: f64 = 121.47;

/// 赤道（J2000）→ 银道的旋转矩阵，行主序。
///
/// 标准值来自银河北极（RA 192.85948°、Dec +27.12825°）与银心（RA 266.405°、
/// Dec −28.936°）；用它把赤道单位向量乘一次就得到银道分量（x 指向银心、
/// z 指向北银极）。
const EQ_TO_GAL: [[f64; 3]; 3] = [
    [-0.054_875_560_4, -0.873_437_090_2, -0.483_835_015_5],
    [0.494_109_427_9, -0.444_829_630_0, 0.746_982_244_5],
    [-0.867_666_149_0, -0.198_076_373_4, 0.455_983_776_2],
];

fn mat_vec(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// 矩阵转置相乘：银道 → 赤道（`EQ_TO_GAL` 是正交阵，逆即转置）。
fn mat_t_vec(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
    ]
}

/// 球坐标（经度、纬度，度）→ 单位向量。
fn sph_to_vec(lon_deg: f64, lat_deg: f64) -> [f64; 3] {
    let (lon, lat) = (lon_deg.to_radians(), lat_deg.to_radians());
    let (sl, cl) = lon.sin_cos();
    let (sb, cb) = lat.sin_cos();
    [cb * cl, cb * sl, sb]
}

/// 单位向量 → (经度 0..360, 纬度 −90..90，度)。
fn vec_to_sph(v: [f64; 3]) -> (f64, f64) {
    let lon = v[1].atan2(v[0]).to_degrees().rem_euclid(360.0);
    let lat = v[2].atan2(v[0].hypot(v[1])).to_degrees();
    (lon, lat)
}

/// 黄道 → 赤道。
pub fn ecl_to_eq(lon_deg: f64, lat_deg: f64) -> (f64, f64) {
    let v = sph_to_vec(lon_deg, lat_deg);
    let (se, ce) = OBLIQUITY_DEG.to_radians().sin_cos();
    vec_to_sph([v[0], v[1] * ce - v[2] * se, v[1] * se + v[2] * ce])
}

/// 赤道 → 银道。
pub fn eq_to_gal(ra_deg: f64, dec_deg: f64) -> (f64, f64) {
    vec_to_sph(mat_vec(&EQ_TO_GAL, sph_to_vec(ra_deg, dec_deg)))
}

/// 银道 → 赤道。
pub fn gal_to_eq(l_deg: f64, b_deg: f64) -> (f64, f64) {
    vec_to_sph(mat_t_vec(&EQ_TO_GAL, sph_to_vec(l_deg, b_deg)))
}

/// 黄道 → 银道。
pub fn ecl_to_gal(lon_deg: f64, lat_deg: f64) -> (f64, f64) {
    let (ra, dec) = ecl_to_eq(lon_deg, lat_deg);
    eq_to_gal(ra, dec)
}

/// 黄道上某一点的银道单位向量（银道系：x 指银心、z 指北银极）。
pub fn ecl_to_gal_vec(lon_deg: f64, lat_deg: f64) -> [f64; 3] {
    let (ra, dec) = ecl_to_eq(lon_deg, lat_deg);
    mat_vec(&EQ_TO_GAL, sph_to_vec(ra, dec))
}

/// 黄道单位向量（黄道系：x 指春分点、z 指黄北极）。
pub fn ecl_vec(lon_deg: f64, lat_deg: f64) -> [f64; 3] {
    sph_to_vec(lon_deg, lat_deg)
}

/// 太阳的银纬（度）。参数是太阳的黄经——也就是「一年走到哪」。
///
/// 这是整个演示的核心曲线：它在一年里从 −60.19° 摆到 +60.19°，
/// 两次过零正是太阳（从地球看）穿过银道面的时刻。
pub fn sun_gal_lat(ecl_lon_deg: f64) -> f64 {
    ecl_to_gal(ecl_lon_deg, 0.0).1
}

/// 儒略日：给定公历年月日（可带小数日），返回 `0h UT` 起算的儒略日。
///
/// 标准 Meeus 算法，1900–2100 年格里高利历内有效。
pub fn jd_from_civil(year: i32, month: u32, day: f64) -> f64 {
    let (y, m) = if month <= 2 {
        (year - 1, month + 12)
    } else {
        (year, month)
    };
    let a = (f64::from(y) / 100.0).floor();
    let b = 2.0 - a + (a / 4.0).floor();
    (365.25 * (f64::from(y) + 4716.0)).floor() + (30.6001 * (f64::from(m) + 1.0)).floor() + day + b
        - 1524.5
}

/// 平恒星时（度，0..360）。
pub fn gmst_deg(jd: f64) -> f64 {
    let d = jd - 2_451_545.0;
    let t = d / 36_525.0;
    (280.460_618_37 + 360.985_647_366_29 * d + 0.000_387_933 * t * t - t * t * t / 38_710_000.0)
        .rem_euclid(360.0)
}

/// 地方恒星时（度，0..360）：`gmst + 东经`。
pub fn lst_deg(jd_ut: f64, lon_east_deg: f64) -> f64 {
    (gmst_deg(jd_ut) + lon_east_deg).rem_euclid(360.0)
}

/// 太阳的黄经（度，0..360），低精度公式（误差 < 0.02°）。
pub fn sun_ecl_lon(jd: f64) -> f64 {
    let n = jd - 2_451_545.0;
    let mean_lon = 280.460 + 0.985_647_4 * n;
    let mean_anom = (357.528 + 0.985_600_3 * n).to_radians();
    (mean_lon + 1.915 * mean_anom.sin() + 0.020 * (2.0 * mean_anom).sin()).rem_euclid(360.0)
}

/// 一年中的第几天（1 起）→ 儒略日（该日 `0h`）。
pub fn jd_of_day_of_year(year: i32, doy: f64) -> f64 {
    jd_from_civil(year, 1, doy)
}

/// 一年中的第几天（1 起）→ (月, 日)。只按演示年份的历法算。
pub fn month_day_of_year(year: i32, doy: u32) -> (u32, u32) {
    const LEN: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let mut rest = doy.clamp(1, if leap { 366 } else { 365 });
    for (i, len) in LEN.iter().enumerate() {
        let len = if i == 1 && leap { 29 } else { *len };
        if rest <= len {
            return (i as u32 + 1, rest);
        }
        rest -= len;
    }
    (12, 31)
}

/// 把角度折到 (−180, 180]。
fn wrap180(x: f64) -> f64 {
    ((x + 180.0) % 360.0 + 360.0) % 360.0 - 180.0
}

/// 太阳银纬两次过零的年积日（黄经 90° / 270° 对应的真实日期）。
///
/// **不能**用 `lon / 360 × 365`：年积日从 1 月 1 日起算（黄经 0° 在 3 月），
/// 而且太阳黄经并非匀速（近日点在 1 月初）。曲线上的交点必须用这组日子，
/// 否则标记会落到 4 月 / 10 月，离真实过零差出两个季节。
pub fn sun_node_days(year: i32) -> [f64; 2] {
    let mut nodes = [f64::NAN; 2];
    let step = 0.25;
    let lon0 = sun_ecl_lon(jd_of_day_of_year(year, 0.5));
    let mut prev = [wrap180(lon0 - 90.0), wrap180(lon0 - 270.0)];
    let mut prev_day = 0.5_f64;
    let mut day = 0.5 + step;
    while day <= 366.0 && (nodes[0].is_nan() || nodes[1].is_nan()) {
        let lon = sun_ecl_lon(jd_of_day_of_year(year, day));
        let cur = [wrap180(lon - 90.0), wrap180(lon - 270.0)];
        for k in 0..2 {
            if nodes[k].is_nan() && prev[k] < 0.0 && cur[k] >= 0.0 {
                let t = prev[k] / (prev[k] - cur[k]);
                nodes[k] = prev_day + t * (day - prev_day);
            }
        }
        prev = cur;
        prev_day = day;
        day += step;
    }
    nodes
}

/// Unix 秒 → 公历年月日（UTC）。Hinnant `civil_from_days`。
fn civil_from_unix(unix_s: f64) -> (i32, u32, u32) {
    // 1970-01-01 00:00 UTC 对应 z = 0
    let z = (unix_s / 86_400.0).floor() as i64;
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((if m <= 2 { y + 1 } else { y }) as i32, m as u32, d as u32)
}

/// 把「今天」映射到演示年（[`DEMO_YEAR`]）的年积日。
///
/// 演示坐标轴固定用 2026 非闰年，但「回到今天」必须跟真实日历的月日对齐；
/// 2 月 29 日钳到 2 月 28 日（doy 59）。
pub fn demo_doy_from_unix(unix_s: f64) -> f64 {
    let (_y, m, d) = civil_from_unix(unix_s);
    if m == 2 && d == 29 {
        return 59.0;
    }
    let doy = match m {
        1 => d,
        2 => 31 + d,
        3 => 59 + d,
        4 => 90 + d,
        5 => 120 + d,
        6 => 151 + d,
        7 => 181 + d,
        8 => 212 + d,
        9 => 243 + d,
        10 => 273 + d,
        11 => 304 + d,
        _ => 334 + d,
    };
    f64::from(doy).clamp(1.0, 365.0)
}

/// 地平坐标：高度角与方位角（度）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Horizon {
    /// 地平高度，−90..90（负值在地平线以下）。
    pub alt: f64,
    /// 方位角，0=北、90=东、180=南、270=西。
    pub az: f64,
}

impl Horizon {
    /// 是否在地平线以上（留 0.5° 余量，画面边缘不抖）。
    pub fn visible(&self) -> bool {
        self.alt > -0.5
    }
}

/// 某一时刻、某一观测点的天球框架：把赤道坐标换算成地平坐标。
#[derive(Clone, Copy, Debug)]
pub struct Sky {
    /// 地方恒星时（度）
    pub lst_deg: f64,
    /// 观测点纬度（度）
    pub lat_deg: f64,
}

impl Sky {
    /// 由「日期（第几天）+ 地方时」构造；`local_hour` 是当地钟表时（0..24）。
    pub fn at(year: i32, doy: f64, local_hour: f64) -> Self {
        Self::at_place(year, doy, local_hour, OBS_LAT_DEG, OBS_LON_DEG)
    }

    /// 同上，但可指定观测点（东经为正）。
    pub fn at_place(year: i32, doy: f64, local_hour: f64, lat_deg: f64, lon_east_deg: f64) -> Self {
        let jd_ut = jd_of_day_of_year(year, doy) + (local_hour - lon_east_deg / 15.0) / 24.0;
        Self {
            lst_deg: lst_deg(jd_ut, lon_east_deg),
            lat_deg,
        }
    }

    /// 赤道坐标 → 地平坐标。
    pub fn eq(&self, ra_deg: f64, dec_deg: f64) -> Horizon {
        let h = (self.lst_deg - ra_deg).to_radians();
        let (sp, cp) = self.lat_deg.to_radians().sin_cos();
        let (sd, cd) = dec_deg.to_radians().sin_cos();
        let (sh, ch) = h.sin_cos();
        let alt = (sp * sd + cp * cd * ch).clamp(-1.0, 1.0).asin();
        let az = (-cd * sh).atan2(sd * cp - cd * sp * ch);
        Horizon {
            alt: alt.to_degrees(),
            az: az.to_degrees().rem_euclid(360.0),
        }
    }

    /// 银道坐标 → 地平坐标。
    pub fn galactic(&self, l_deg: f64, b_deg: f64) -> Horizon {
        let (ra, dec) = gal_to_eq(l_deg, b_deg);
        self.eq(ra, dec)
    }

    /// 黄道坐标 → 地平坐标。
    pub fn ecliptic(&self, lon_deg: f64, lat_deg: f64) -> Horizon {
        let (ra, dec) = ecl_to_eq(lon_deg, lat_deg);
        self.eq(ra, dec)
    }

    /// 银心（银经 0°、银纬 0°）的地平坐标。
    pub fn galactic_center(&self) -> Horizon {
        self.galactic(0.0, 0.0)
    }

    /// 反银心（银经 180°、银纬 0°）的地平坐标。
    pub fn anticenter(&self) -> Horizon {
        self.galactic(180.0, 0.0)
    }
}

/// 四季采样：日期、太阳黄经、以及「21 点看到什么」的一句话说明。
#[derive(Clone, Copy, Debug)]
pub struct Season {
    /// 稳定 key（按钮/测试用）
    pub key: &'static str,
    /// 中文名
    pub name: &'static str,
    /// 演示年份里的第几天（1 起）
    pub doy: f64,
    /// 日期文本
    pub date: &'static str,
    /// 这一夜银河的看点（数值部分由 UI 现算，这里只写定性结论）
    pub note: &'static str,
}

/// 四季节点。顺序按天文年：春分 → 夏至 → 秋分 → 冬至。
pub const SEASONS: [Season; 4] = [
    Season {
        key: "spring",
        name: "春分",
        doy: 79.0,
        date: "3 月 20 日",
        note: "猎户与冬季银河西沉，银心还在地平线下；夜空里银河最暗淡的一段正对着西边。",
    },
    Season {
        key: "summer",
        name: "夏至",
        doy: 172.0,
        date: "6 月 21 日",
        note: "银心低悬东南，天黑人马座一带就压在地平线上，23 点前后升到全年最高。",
    },
    Season {
        key: "autumn",
        name: "秋分",
        doy: 266.0,
        date: "9 月 23 日",
        note: "天鹅座与夏季大三角过顶，银河从西南经天顶横到东北，是全年最舒展的一段。",
    },
    Season {
        key: "winter",
        name: "冬至",
        doy: 355.0,
        date: "12 月 21 日",
        note: "银心深埋地平线下，高悬的是御夫—金牛—猎户这一侧的反银心段，银河最暗。",
    },
];

/// 按太阳黄经返回最近的季节下标（0 春分 / 1 夏至 / 2 秋分 / 3 冬至）。
pub fn season_index(lon_deg: f64) -> usize {
    let k = (lon_deg.rem_euclid(360.0) / 90.0).round() as usize;
    k % 4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    /// 两面夹角：太阳在黄经 180°（秋分）处银纬最高，应当就是 60.19°。
    #[test]
    fn plane_angle_matches_solar_galactic_latitude() {
        let b_autumn = sun_gal_lat(180.0);
        let b_spring = sun_gal_lat(0.0);
        assert!(
            close(b_autumn, PLANE_ANGLE_DEG, 0.2),
            "秋分太阳银纬 {b_autumn:.3}° 应约等于 +{PLANE_ANGLE_DEG}°"
        );
        assert!(
            close(b_spring, -PLANE_ANGLE_DEG, 0.2),
            "春分太阳银纬 {b_spring:.3}° 应约等于 −{PLANE_ANGLE_DEG}°"
        );
    }

    /// 交线：银纬在黄经 90° / 270° 处过零（太阳一年两次「穿过银道面」）。
    #[test]
    fn nodes_are_at_ecliptic_longitude_90_and_270() {
        assert!(sun_gal_lat(90.0).abs() < 0.3, "黄经 90° 银纬应≈0");
        assert!(sun_gal_lat(270.0).abs() < 0.3, "黄经 270° 银纬应≈0");
        // 过零方向：黄经 90° 之后变正（银道面以北），270° 之后变负
        assert!(
            sun_gal_lat(95.0) > 0.0 && sun_gal_lat(85.0) < 0.0,
            "过升交点后应转正"
        );
        assert!(
            sun_gal_lat(275.0) < 0.0 && sun_gal_lat(265.0) > 0.0,
            "过降交点后应转负"
        );
    }

    /// 银心必须落在银经 0°、银纬 0°；黄经 266.85° 的银纬应约 −5.5°。
    #[test]
    fn galactic_center_round_trips() {
        let (l, b) = ecl_to_gal(GAL_CENTER_ECL_LON_DEG, GAL_CENTER_ECL_LAT_DEG);
        assert!(
            close(l, 0.0, 0.6) || close(l, 360.0, 0.6),
            "银心银经 {l:.3}"
        );
        assert!(close(b, 0.0, 0.3), "银心银纬 {b:.3}");

        let (ra, dec) = gal_to_eq(0.0, 0.0);
        assert!(close(ra, 266.405, 0.1), "银心赤经 {ra:.3}");
        assert!(close(dec, -28.936, 0.1), "银心赤纬 {dec:.3}");
    }

    /// 坐标往返：黄道→赤道→银道必须能转回来。
    #[test]
    fn coordinate_round_trip() {
        let angle_diff = |a: f64, b: f64| (a - b + 540.0).rem_euclid(360.0) - 180.0;
        for lon in [0.0, 47.0, 123.0, 266.85, 355.0] {
            let (ra, dec) = ecl_to_eq(lon, 0.0);
            let (l, b) = eq_to_gal(ra, dec);
            let (ra2, dec2) = gal_to_eq(l, b);
            // 1e-7° 是浮点往返的现实精度（约 1 cm 的天球弧长），不是公式误差
            assert!(
                angle_diff(ra, ra2).abs() < 1e-7 && angle_diff(dec, dec2).abs() < 1e-7,
                "黄经 {lon}° 往返漂移：({ra:.9},{dec:.9}) → ({ra2:.9},{dec2:.9})"
            );
        }
    }

    /// 观测点纬度决定天极高度：北天极的地平高度 = 纬度。
    #[test]
    fn celestial_pole_altitude_equals_latitude() {
        let sky = Sky::at(DEMO_YEAR, 172.0, 21.0);
        let p = sky.eq(0.0, 90.0);
        assert!(close(p.alt, OBS_LAT_DEG, 1e-6), "天极高度 {:.4}", p.alt);
        // 天顶方向（赤纬 = 纬度、时角 0）高度应为 90°
        let zenith = sky.eq(sky.lst_deg, OBS_LAT_DEG);
        assert!(close(zenith.alt, 90.0, 1e-6), "天顶高度 {:.4}", zenith.alt);
    }

    /// 子午线方向：时角 0 且赤纬低于纬度的天体在正南。
    #[test]
    fn meridian_south_azimuth() {
        let sky = Sky::at(DEMO_YEAR, 172.0, 21.0);
        let h = sky.eq(sky.lst_deg, 0.0);
        assert!(close(h.az, 180.0, 0.5), "正南方位角 {:.2}", h.az);
        assert!(h.alt > 0.0);
    }

    /// 恒星时：J2000.0 历元（JD 2451545.0，2000-01-01 12h UT）的 GMST 是 280.4606°。
    #[test]
    fn gmst_at_j2000() {
        let jd = jd_from_civil(2000, 1, 1.5);
        assert!(close(jd, 2_451_545.0, 1e-6), "J2000 儒略日 {jd:.6}");
        assert!(close(gmst_deg(jd), 280.460_618_37, 1e-6));
    }

    /// 四季 21:00（上海）的地平高度必须与肉眼经验一致——
    /// 这是整个演示的「事实底线」，写死在这里防止以后改公式改坏。
    #[test]
    fn seasonal_milky_way_heights_match_reality() {
        // 夏至 21:00：银心低悬东南，约 18°
        let summer = Sky::at(DEMO_YEAR, 172.0, 21.0).galactic_center();
        assert!(
            (12.0..25.0).contains(&summer.alt),
            "夏至 21:00 银心高度 {:.1}°",
            summer.alt
        );
        assert!(
            (90.0..180.0).contains(&summer.az),
            "夏至 21:00 银心方位 {:.1}°（应偏东南）",
            summer.az
        );
        // 夏至 23:00（中天附近）：接近全年最高的约 30°
        let summer_noon = Sky::at(DEMO_YEAR, 172.0, 23.3).galactic_center();
        assert!(
            summer_noon.alt > summer.alt + 8.0,
            "银心 23:00 应比 21:00 高：{:.1} vs {:.1}",
            summer_noon.alt,
            summer.alt
        );
        // 冬至 21:00：银心在地平线下 40° 以上
        let winter = Sky::at(DEMO_YEAR, 355.0, 21.0).galactic_center();
        assert!(winter.alt < -40.0, "冬至 21:00 银心高度 {:.1}°", winter.alt);
        // 冬至的看点反过来：反银心高悬
        let anticenter = Sky::at(DEMO_YEAR, 355.0, 21.0).anticenter();
        assert!(
            anticenter.alt > 50.0,
            "冬至 21:00 反银心高度 {:.1}°",
            anticenter.alt
        );
        // 秋分 21:00：银心西沉、仍在地平线上方一点点
        let autumn = Sky::at(DEMO_YEAR, 266.0, 21.0).galactic_center();
        assert!(
            (5.0..22.0).contains(&autumn.alt),
            "秋分 21:00 银心高度 {:.1}°",
            autumn.alt
        );
        // 春分 21:00：银心早已落下
        let spring = Sky::at(DEMO_YEAR, 79.0, 21.0).galactic_center();
        assert!(spring.alt < -30.0, "春分 21:00 银心高度 {:.1}°", spring.alt);
    }

    /// 太阳本身：21:00 一定在地平线下（否则谈不上看银河）。
    #[test]
    fn sun_is_below_horizon_at_night() {
        for s in SEASONS {
            let sky = Sky::at(DEMO_YEAR, s.doy, 21.0);
            let lon = sun_ecl_lon(jd_of_day_of_year(DEMO_YEAR, s.doy));
            let sun = sky.ecliptic(lon, 0.0);
            assert!(
                sun.alt < -5.0,
                "{} 21:00 太阳高度 {:.1}°（应明显在地平线下）",
                s.name,
                sun.alt
            );
        }
    }

    /// 日期换算：2026 年不是闰年，6 月 21 日是第 172 天。
    #[test]
    fn day_of_year_conversion() {
        assert_eq!(month_day_of_year(DEMO_YEAR, 1), (1, 1));
        assert_eq!(month_day_of_year(DEMO_YEAR, 172), (6, 21));
        assert_eq!(month_day_of_year(DEMO_YEAR, 266), (9, 23));
        assert_eq!(month_day_of_year(DEMO_YEAR, 365), (12, 31));
        // 越界不 panic，钳到两端
        assert_eq!(month_day_of_year(DEMO_YEAR, 999), (12, 31));
    }

    /// 交点日必须落在夏至 / 冬至附近，绝不能是 `lon/360×365` 的 4 月 / 10 月。
    #[test]
    fn sun_node_days_are_near_solstices() {
        let [d90, d270] = sun_node_days(DEMO_YEAR);
        assert!(
            (168.0..178.0).contains(&d90),
            "黄经 90° 交点 doy={d90:.2}，应在夏至（172）附近，而不是 lon/360×365≈91"
        );
        assert!(
            (350.0..360.0).contains(&d270),
            "黄经 270° 交点 doy={d270:.2}，应在冬至（355）附近，而不是 lon/360×365≈274"
        );
        // 真实过零：这两个日子上的太阳银纬应≈0
        for d in [d90, d270] {
            let lon = sun_ecl_lon(jd_of_day_of_year(DEMO_YEAR, d));
            assert!(sun_gal_lat(lon).abs() < 0.05, "doy={d:.2} 太阳银纬未过零");
        }
    }

    /// 「回到今天」：unix → 演示年积日，闰日钳到 2/28。
    #[test]
    fn demo_doy_from_unix_maps_calendar_month_day() {
        // 锚点全部用「距 1970-01-01 的整天数」表示，避免硬编码 unix 秒。
        // 1970 非闰年：6/21 = doy 172，12/31 = doy 365
        assert_eq!(demo_doy_from_unix(171.0 * 86_400.0), 172.0);
        assert_eq!(demo_doy_from_unix(364.0 * 86_400.0), 365.0);
        assert_eq!(demo_doy_from_unix(0.0), 1.0);
        // 1972-02-29（闰日）：1970+1971 = 730 天 + 第 60 天 - 1 = 789
        assert_eq!(demo_doy_from_unix(789.0 * 86_400.0), 59.0);
    }

    /// 太阳黄经：春分≈0°、夏至≈90°、秋分≈180°、冬至≈270°（容差 1.5°）。
    #[test]
    fn solar_longitude_hits_the_season_dates() {
        for (doy, want) in [(79.0, 0.0), (172.0, 90.0), (266.0, 180.0), (355.0, 270.0)] {
            let lon = sun_ecl_lon(jd_of_day_of_year(DEMO_YEAR, doy));
            let diff = (lon - want + 540.0).rem_euclid(360.0) - 180.0;
            assert!(
                diff.abs() < 1.5,
                "第 {doy} 天太阳黄经 {lon:.2}°，应为 {want}° 附近（差 {diff:.2}°）"
            );
        }
    }

    /// 季节索引：黄经落在哪个象限就归哪个季节节点。
    #[test]
    fn season_index_by_longitude() {
        assert_eq!(season_index(0.0), 0);
        assert_eq!(season_index(89.0), 1);
        assert_eq!(season_index(181.0), 2);
        assert_eq!(season_index(275.0), 3);
        assert_eq!(season_index(359.0), 0);
    }

    /// 银道面在天空里穿过黄道：交线银经 6.34° 处的地平高度应接近黄道黄经 270° 的方向。
    #[test]
    fn galactic_node_lies_on_the_ecliptic() {
        let (lon, lat) = {
            let (ra, dec) = gal_to_eq(NODE_GAL_LON_DEG, 0.0);
            // 反算回黄道，只验证它确实在黄道附近
            let (se, ce) = OBLIQUITY_DEG.to_radians().sin_cos();
            let v = [
                dec.to_radians().cos() * ra.to_radians().cos(),
                dec.to_radians().cos() * ra.to_radians().sin(),
                dec.to_radians().sin(),
            ];
            let y = v[1] * ce + v[2] * se;
            let z = -v[1] * se + v[2] * ce;
            (
                y.atan2(v[0]).to_degrees().rem_euclid(360.0),
                z.asin().to_degrees(),
            )
        };
        assert!(lat.abs() < 0.1, "交线黄纬应为 0，实得 {lat:.3}°");
        assert!(
            close(lon, 270.0, 1.0),
            "交线黄经应落在 270° 附近，实得 {lon:.3}°"
        );
    }
}
