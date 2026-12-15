// 把 NASA Exoplanet Archive (pscomppars) 导出的 CSV 合并进 data/world.json。
//
//   1) stars：已有条目原样保留（仅补 note）；新增有行星的宿主恒星（含中文名/拼音/检索别名）
//   2) exoplanets：新增系外行星数组（半长轴/周期/质量/半径为档案实测或档案估值）
//
// 数据来源：https://exoplanetarchive.ipac.caltech.edu/ （pscomppars 表，2026-12 快照）
// 用法：node tools/gen-exo-data.mjs <nearby.csv> [far.csv ...]  （工作目录 = 仓库根）
//
// 轨道取向（升交点/倾角/近星点幅角/相位）为示意值：真实系统的取向大多未知，
// 这里按名字哈希确定性生成，保证每次生成布局一致、同系统行星共面错相。

import { readFileSync, writeFileSync } from "node:fs";

const LY_PER_PC = 3.26156;
const R_EARTH_KM = 6371.0;

/* ============================ CSV ============================ */

function parseCsv(text) {
  const rows = [];
  let row = [], field = "", inQ = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (inQ) {
      if (c === '"') {
        if (text[i + 1] === '"') { field += '"'; i++; }
        else inQ = false;
      } else field += c;
    } else if (c === '"') inQ = true;
    else if (c === ",") { row.push(field); field = ""; }
    else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      row.push(field); field = "";
      if (row.some((f) => f !== "")) rows.push(row);
      row = [];
    } else field += c;
  }
  if (field !== "" || row.length) { row.push(field); rows.push(row); }
  const head = rows[0];
  return rows.slice(1).map((r) => Object.fromEntries(head.map((h, i) => [h, r[i] ?? ""])));
}

/* ============================ 命名 ============================ */

// 已在 world.json 里的恒星：宿主名 → 既有显示名（不动它们的其他字段）
const EXISTING = {
  "Proxima Cen": "比邻星",
  "Barnard's star": "巴纳德星",
  "eps Eri": "波江座 ε",
  "tau Cet": "鲸鱼座 τ",
  "GJ 411": "拉兰德 21185",
  "HD 62509": "北河三",
};

// 有既定译名/更好检索别名的宿主（不在 EXISTING 里的）
const SPECIAL = {
  "TRAPPIST-1": { name: "特拉比斯特-1", py: "te la bi si te", en: "trappist-1 trappist" },
  "Teegarden's Star": { name: "蒂加登星", py: "di jia deng xing", en: "teegarden teegardens star" },
  Kapteyn: { name: "卡普坦星", py: "ka pu tan xing", en: "kapteyn kapteyns star" },
  "YZ Cet": { name: "鲸鱼座 YZ", py: "jing yu zuo", en: "yz cet" },
  "bet Pic": { name: "绘架座 β", py: "hui jia zuo beta", en: "beta pictoris bet pic" },
  // 希腊字母在拼音里写成英文读法：既搜得到，也保证与同星座条目的检索长度关系正确
  // （「仙女座 υ」若只写 xian nv zuo，会比「仙女座星系」的拼音短，搜 xiannv 反而压住星系）
  "eps Ind A": { name: "印第安座 ε A", py: "yin di an zuo epsilon a", en: "epsilon indi a eps ind a" },
  "gam Cep": { name: "仙王座 γ", py: "xian wang zuo gamma", en: "gamma cephei gam cep" },
  "rho CrB": { name: "北冕座 ρ", py: "bei mian zuo rho", en: "rho coronae borealis rho crb" },
  "tau Boo": { name: "牧夫座 τ", py: "mu fu zuo tau", en: "tau bootis tau boo" },
  "ups And": { name: "仙女座 υ", py: "xian nv zuo upsilon", en: "upsilon andromedae ups and" },
  "61 Vir": { name: "室女座 61", py: "shi nv zuo 61", en: "61 virginis 61 vir" },
  "47 UMa": { name: "大熊座 47", py: "da xiong zuo 47", en: "47 ursae majoris 47 uma" },
  "55 Cnc": { name: "巨蟹座 55", py: "ju xie zuo 55", en: "55 cancri 55 cnc rho1 cancri" },
  "55 Cnc B": { name: "巨蟹座 55 B", py: "ju xie zuo 55 b", en: "55 cancri b 55 cnc b" },
  "51 Peg": { name: "飞马座 51", py: "fei ma zuo 51", en: "51 pegasi 51 peg" },
  "14 Her": { name: "武仙座 14", py: "wu xian zuo 14", en: "14 herculis 14 her" },
  "7 CMa": { name: "大犬座 7", py: "da quan zuo 7", en: "7 canis majoris 7 cma" },
  "70 Vir": { name: "室女座 70", py: "shi nv zuo 70", en: "70 virginis 70 vir" },
  "AU Mic": { name: "显微镜座 AU", py: "xian wei jing zuo", en: "au microscopii au mic" },
  "HD 219134": { name: "HD 219134", py: "hd 219134", en: "hd 219134 gj 892 gliese 892" },
  "Gliese 12": { name: "格利泽 12", py: "ge li ze 12", en: "gliese 12 gj 12" },
  "Gl 725 A": { name: "格利泽 725 A", py: "ge li ze 725 a", en: "gl 725 a gj 725 a struve 2398 a" },
  "Gl 725 B": { name: "格利泽 725 B", py: "ge li ze 725 b", en: "gl 725 b gj 725 b struve 2398 b" },
  "GJ 273": { name: "格利泽 273", py: "ge li ze 273", en: "gj 273 gliese 273 luyten luytens star" },
  "KOI-351": { name: "开普勒-90", py: "kai pu le 90", en: "kepler-90 koi-351" },
};

// 棕矮星 / 白矮星的行星级质量伴星，不是恒星行星系统，不收录
const EXCLUDE = /^(WD |VHS |WISEP |CWISEP |COCONUTS-)/;

// 行星手写注记（pl_name → note），没有的用类型词
const PLANET_NOTES = {
  "Proxima Cen b": "已知距太阳最近的系外行星",
  "Proxima Cen d": "已知质量最轻的系外行星之一",
  "Barnard b": "绕最近单颗恒星的亚地球行星",
  "TRAPPIST-1 b": "JWST 证实没有明显大气",
  "TRAPPIST-1 d": "宜居带内缘",
  "TRAPPIST-1 e": "JWST 疑似发现含氮大气",
  "TRAPPIST-1 f": "与地球等大",
  "Gl 725 B c": "2026 年发现 · 第二近的宜居带行星",
  "eps Eri b": "最近的气态巨行星",
  "51 Peg b": "首颗绕类太阳恒星发现的行星",
  "HD 189733 b": "大气呈蓝色的热木星",
  "55 Cnc e": "公转不到一天的岩浆世界",
  "Kepler-452 b": "地球的表亲",
  "Kepler-186 f": "首颗位于宜居带的类地行星",
  "Kepler-442 b": "宜居带内最类地的目标之一",
  "Kepler-725 c": "中国团队发现的宜居带超级地球",
  "K2-18 b": "大气含水汽的海洋世界",
  "GJ 667 C c": "宜居带超级地球",
  "tau Cet f": "天仓五宜居带超级地球",
};

// 汉字 → 拼音音节（只覆盖名字里会出现的词）
const HANZI_PY = [
  ["特拉比斯特", "te la bi si te"],
  ["开普勒", "kai pu le"],
  ["格利泽", "ge li ze"],
  ["沃尔夫", "wo er fu"],
  ["罗斯", "luo si"],
  ["拉兰德", "la lan de"],
  ["卡普坦", "ka pu tan"],
  ["蒂加登", "di jia deng"],
  ["比邻星", "bi lin xing"],
  ["巴纳德", "ba na de"],
  ["北河三", "bei he san"],
  ["波江座", "bo jiang zuo"],
  ["鲸鱼座", "jing yu zuo"],
  ["仙女座", "xian nv zuo"],
  ["绘架座", "hui jia zuo"],
  ["印第安座", "yin di an zuo"],
  ["仙王座", "xian wang zuo"],
  ["北冕座", "bei mian zuo"],
  ["牧夫座", "mu fu zuo"],
  ["室女座", "shi nv zuo"],
  ["大熊座", "da xiong zuo"],
  ["巨蟹座", "ju xie zuo"],
  ["飞马座", "fei ma zuo"],
  ["武仙座", "wu xian zuo"],
  ["大犬座", "da quan zuo"],
  ["显微镜座", "xian wei jing zuo"],
];

function namePy(name) {
  let s = name.toLowerCase();
  let out = [];
  for (const [han, py] of HANZI_PY) {
    if (s.includes(han)) {
      out.push(py);
      s = s.split(han).join(" ");
    }
  }
  // 剩余片段：字母/数字按空格分词直接并入（如 "887"、"a"、"hd"）；希腊字母等符号丢弃
  for (const tok of s.split(/[\s-]+/)) {
    if (/^[a-z0-9]+$/.test(tok)) out.push(tok);
  }
  return out.join(" ");
}

function starNaming(host) {
  if (SPECIAL[host]) return SPECIAL[host];
  let m;
  if ((m = host.match(/^GJ (\d+(?:\.\d+)?)(?: ([A-Z]))?$/))) {
    const num = m[1] + (m[2] ? " " + m[2] : "");
    const name = `格利泽 ${num}`;
    return { name, py: namePy(name), en: `gj ${num} gliese ${num}` };
  }
  if ((m = host.match(/^Gl (\d+)(?: ([A-Z]))?$/))) {
    const num = m[1] + (m[2] ? " " + m[2] : "");
    const name = `格利泽 ${num}`;
    return { name, py: namePy(name), en: `gl ${num} gj ${num} gliese ${num}` };
  }
  if ((m = host.match(/^Gliese (\d+)$/))) {
    const name = `格利泽 ${m[1]}`;
    return { name, py: namePy(name), en: `${host.toLowerCase()} gj ${m[1]}` };
  }
  if ((m = host.match(/^Kepler-(\d+)$/))) {
    const name = `开普勒-${m[1]}`;
    return { name, py: namePy(name), en: host.toLowerCase() };
  }
  if ((m = host.match(/^Wolf (\d+)$/))) {
    const name = `沃尔夫 ${m[1]}`;
    return { name, py: namePy(name), en: host.toLowerCase() };
  }
  if ((m = host.match(/^Ross (\d+)$/))) {
    const name = `罗斯 ${m[1]}`;
    return { name, py: namePy(name), en: host.toLowerCase() };
  }
  // HD / HIP / LHS / LTT / TOI / TYC / LSPM / HN / HR / CD / G 等目录名原样保留
  return {
    name: host,
    py: namePy(host),
    en: host.toLowerCase().replace(/-/g, " ") + " " + host.toLowerCase(),
  };
}

/* ============================ 颜色 / 类型 ============================ */

function starColor(teff) {
  const t = Number(teff) || 3300;
  if (t < 3200) return [255, 148, 130];
  if (t < 3800) return [255, 156, 138];
  if (t < 4500) return [255, 183, 143];
  if (t < 5200) return [255, 217, 168];
  if (t < 5800) return [255, 233, 196];
  if (t < 6500) return [255, 244, 220];
  return [226, 238, 255];
}

function planetColor(rade, insol) {
  if (rade > 8) return insol > 30 ? [255, 143, 107] : [217, 160, 116];
  if (rade > 4) return [95, 127, 224];
  if (rade > 2) return [120, 172, 224];
  if (insol > 8) return [224, 112, 74];
  if (insol >= 0.25 && insol <= 1.8) return [110, 170, 210];
  return [186, 168, 148];
}

function typeWord(rade) {
  if (rade <= 1.6) return "岩质行星";
  if (rade <= 2.0) return "超级地球";
  if (rade <= 4.0) return "亚海王星";
  if (rade <= 9.0) return "海王星类";
  return "气态巨行星";
}

// 仅有质量时的质量-半径关系（地球单位），用于 pl_rade 缺失的径向速度行星
function massRadius(me) {
  if (!(me > 0)) return 1.0;
  if (me < 2) return Math.pow(me, 0.27);
  if (me < 30) return 0.95 * Math.pow(me, 0.5);
  return Math.min(12.5, 11.2 + 0.6 * Math.log10(me / 300));
}

/* ============================ 轨道取向（确定性哈希） ============================ */

function hash32(s) {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}
const deg = (h, mod) => (h % mod) / 10;

/* ============================ 主流程 ============================ */

const [,, ...csvPaths] = process.argv;
if (!csvPaths.length) {
  console.error("用法: node tools/gen-exo-data.mjs <nearby.csv> [far.csv ...]");
  process.exit(1);
}

const rows = csvPaths.flatMap((p) => parseCsv(readFileSync(p, "utf8")));

// 按宿主分组（同一宿主只取一份恒星参数）
const hosts = new Map();
for (const r of rows) {
  const host = r.hostname;
  if (!host || EXCLUDE.test(host)) continue;
  const a = Number(r.pl_orbsmax);
  if (!(a > 0)) continue; // 没有轨道半长轴的不画轨道
  if (!hosts.has(host)) hosts.set(host, { star: r, planets: [] });
  hosts.get(host).planets.push(r);
}

// 读现有 world.json
const worldPath = "data/world.json";
const rawText = readFileSync(worldPath, "utf8");
const world = JSON.parse(rawText);
const existingByName = new Map(world.stars.map((s) => [s.name, s]));

const newStars = [];
const exoplanets = [];
const usedNames = new Set(world.stars.map((s) => s.name));

for (const [host, { star, planets }] of hosts) {
  const naming = starNaming(host);
  const isExisting = EXISTING[host] !== undefined;
  const name = isExisting ? EXISTING[host] : naming.name;
  if (usedNames.has(name) && !isExisting) {
    console.error(`跳过重复星名: ${name} (${host})`);
    continue;
  }

  const hzList = planets.filter((p) => {
    const ins = Number(p.pl_insol);
    return ins >= 0.25 && ins <= 1.8;
  });
  const note = `${planets.length} 颗行星` + (hzList.length ? `，${hzList.length} 颗宜居带` : "");

  if (!isExisting) {
    usedNames.add(name);
    const dLy = Number(star.sy_dist) * LY_PER_PC;
    // 目录星默认跟次要系外行星一档（25），免得 180 颗格利泽/HD 淹没标签位；
    // 有宜居带行星的宿主提一档（10，进「主要」），著名手写星（EXISTING）pri 原样保留。
    const pri = hzList.length ? 10 : 25;
    newStars.push({
      name,
      en: naming.en.trim(),
      py: naming.py,
      d_ly: round(dLy, 2),
      ra_h: round(Number(star.ra) / 15, 6),
      dec_deg: round(Number(star.dec), 6),
      rgb: starColor(star.st_teff),
      pri,
      far: dLy > 196, // 更远的地标：约 60 pc 外
      note,
    });
  }

  for (const p of planets) {
    const tokens = p.pl_name.trim().split(/\s+/);
    const last = tokens[tokens.length - 1].toLowerCase();
    // 常规命名「宿主 + 单字母」；TOI 候选体式的 ".01" 后缀保留原名
    const pName = /^[a-z]$/.test(last) ? `${name} ${last}` : p.pl_name.trim();
    const rade = Number(p.pl_rade) || massRadius(Number(p.pl_bmasse));
    const insol = Number(p.pl_insol) || 0;
    const aU = Number(p.pl_orbsmax);
    const per = Number(p.pl_orbper) || 0;
    const ecc = Number(p.pl_orbeccen) || 0;
    const hz = insol >= 0.25 && insol <= 1.8;
    const isExistingStar = isExisting;
    // en：宿主所有别名 + 字母（带空格/不带空格两种写法都能搜到）
    const hostEn = isExistingStar ? existingByName.get(name).en : naming.en.trim();
    const compactEn = hostEn.replace(/\s+/g, "");
    const en = /^[a-z]$/.test(last)
      ? `${hostEn} ${last} ${compactEn}${last}`
      : `${p.pl_name.trim()} ${p.pl_name.replace(/[\s.-]+/g, "").toLowerCase()}`;
    const py = `${isExistingStar ? existingByName.get(name).py : naming.py} ${last}`;
    const noteTxt = PLANET_NOTES[p.pl_name] || typeWord(rade);

    exoplanets.push({
      name: pName,
      parent: name,
      en: en.trim(),
      py,
      a_au: round(aU, 6),
      rkm: Math.round(rade * R_EARTH_KM),
      mass_me: round(Number(p.pl_bmasse) || 0, 3),
      period_d: round(per, 4),
      hz,
      note: noteTxt,
      rgb: planetColor(rade, insol),
      pri: hz ? 3 : 25,
      ...(ecc > 0 ? { ecc: round(ecc, 4) } : {}),
      incl_deg: deg(hash32(host + "i"), 1600) - 80,
      node_deg: deg(hash32(host + "n"), 3600),
      argp_deg: deg(hash32(pName + "w"), 3600),
      m0_deg: deg(hash32(pName + "m"), 3600),
    });
  }
}

// 已有恒星补 note（有行星的）
for (const s of world.stars) {
  const hostEntry = [...hosts.entries()].find(([, v]) => EXISTING[v.star.hostname] === s.name);
  if (hostEntry) {
    const planets = hostEntry[1].planets;
    const hzN = planets.filter((p) => {
      const ins = Number(p.pl_insol);
      return ins >= 0.25 && ins <= 1.8;
    }).length;
    s.note = `${planets.length} 颗行星` + (hzN ? `，${hzN} 颗宜居带` : "");
  }
}

// 排序：新恒星按距离；系外行星按母星顺序 + 半长轴
newStars.sort((a, b) => a.d_ly - b.d_ly);
const starOrder = new Map([...world.stars, ...newStars].map((s, i) => [s.name, i]));
exoplanets.sort(
  (a, b) => (starOrder.get(a.parent) ?? 0) - (starOrder.get(b.parent) ?? 0) || a.a_au - b.a_au
);

/* ============================ 序列化（文本拼接，保留其他段落格式） ============================ */

const fmt = (v) => {
  if (typeof v === "number") return Number.isInteger(v) ? String(v) : String(v);
  return JSON.stringify(v);
};
const starLine = (s) =>
  `    { "name": ${JSON.stringify(s.name)}, "en": ${JSON.stringify(s.en)}, "py": ${JSON.stringify(s.py)}, ` +
  `"d_ly": ${fmt(s.d_ly)}, "ra_h": ${fmt(s.ra_h)}, "dec_deg": ${fmt(s.dec_deg)}, ` +
  `"rgb": [${s.rgb.join(", ")}], "pri": ${s.pri}, "far": ${s.far}, "note": ${JSON.stringify(s.note ?? "")} }`;
const exoLine = (x) => {
  const el = [
    x.ecc !== undefined ? ` "ecc": ${fmt(x.ecc)},` : "",
    ` "incl_deg": ${fmt(round(x.incl_deg, 2))}, "node_deg": ${fmt(round(x.node_deg, 2))},`,
    ` "argp_deg": ${fmt(round(x.argp_deg, 2))}, "m0_deg": ${fmt(round(x.m0_deg, 2))} }`,
  ].join("");
  return (
    `    { "name": ${JSON.stringify(x.name)}, "parent": ${JSON.stringify(x.parent)}, ` +
    `"en": ${JSON.stringify(x.en)}, "py": ${JSON.stringify(x.py)}, ` +
    `"a_au": ${fmt(x.a_au)}, "rkm": ${x.rkm}, "mass_me": ${fmt(x.mass_me)}, "period_d": ${fmt(x.period_d)}, ` +
    `"hz": ${x.hz}, "note": ${JSON.stringify(x.note)}, "rgb": [${x.rgb.join(", ")}], "pri": ${x.pri},` +
    el
  );
};

const starsBlock = `[\n${[...world.stars, ...newStars].map(starLine).join(",\n")}\n  ]`;
const exoBlock = `[\n${exoplanets.map(exoLine).join(",\n")}\n  ]`;

function spliceBlock(text, key, replacement) {
  const keyAt = text.indexOf(`"${key}"`);
  if (keyAt < 0) throw new Error(`找不到键 ${key}`);
  const arrAt = text.indexOf("[", keyAt);
  let depth = 0, inStr = false, esc = false, end = -1;
  for (let i = arrAt; i < text.length; i++) {
    const c = text[i];
    if (inStr) {
      if (esc) esc = false;
      else if (c === "\\") esc = true;
      else if (c === '"') inStr = false;
    } else if (c === '"') inStr = true;
    else if (c === "[") depth++;
    else if (c === "]") {
      depth--;
      if (depth === 0) { end = i; break; }
    }
  }
  if (end < 0) throw new Error(`键 ${key} 的数组没有闭合`);
  return text.slice(0, arrAt) + replacement + text.slice(end + 1);
}

let out = spliceBlock(rawText, "stars", starsBlock);
// 在 stars 段后插入 exoplanets（紧跟 "milky_way" 之前）
if (out.includes('"exoplanets"')) {
  out = spliceBlock(out, "exoplanets", exoBlock);
} else {
  const at = out.indexOf('"milky_way"');
  if (at < 0) throw new Error("找不到 milky_way");
  out = out.slice(0, at) + `"exoplanets": ${exoBlock},\n  ` + out.slice(at);
}

writeFileSync(worldPath, out);
console.log(`宿主恒星：${hosts.size} 个（新增 ${newStars.length}，沿用 ${hosts.size - newStars.length}）`);
console.log(`系外行星：${exoplanets.length} 颗（宜居带 ${exoplanets.filter((x) => x.hz).length}）`);

function round(v, d) {
  if (!Number.isFinite(v)) return 0;
  const f = 10 ** d;
  return Math.round(v * f) / f;
}
