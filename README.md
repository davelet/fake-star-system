# fake star system

An interactive, real-scale map of the solar system and its immediate stellar neighbourhood.

`fake star system` is a desktop visualisation that lets you zoom continuously from the surface of the Sun, through the orbits of the planets and the heliosphere, out to nearby stars, the Galactic Centre and the galaxies of the Local Group — over twelve orders of magnitude in one scene. Every radius, orbit and distance is derived from real values; when an object becomes smaller than a pixel the program switches to a labelled marker instead of silently inflating it.

The application is written in Rust with [egui / eframe](https://github.com/emilk/egui) 0.38 and a custom wgpu rendering pipeline. It runs as a borderless fullscreen window on Windows, Linux and macOS.

---

## Screenshots

All screenshots below were captured from a development build at 1536 × 864.

### The default view

![Default view of fake star system: planets, orbital lines, probe labels, readout panel and preset controls](docs/screenshots/main-interface.png)

The default camera looks down on the inner and middle solar system. The upper-left panel shows the current scale, the lower-left panel holds the presets and display switches, and the right-hand panel lists every catalogued body. Orbital lines are drawn from Keplerian elements; clicking one flies the camera to the body on that orbit.

### Inner solar system and Parker Solar Probe

![Inner solar system with the highly eccentric orbit of Parker Solar Probe](docs/screenshots/inner-system.png)

The **Inner Solar System** preset shows Earth, Venus, Mercury and the extremely elongated orbit of Parker Solar Probe. Its label reports the live heliocentric distance (about 0.42 AU in this frame) and the mission note. The probe is the only spacecraft in the catalogue that actually orbits the Sun: its position is solved from Kepler's equation for the current time rather than being a fixed point in the sky.

### Type-to-search

![Type-to-search HUD after typing ma, showing a ranked result list and selected target](docs/screenshots/type-search.png)

Typing letters anywhere in the scene opens a compact search HUD at the top centre. Results are ranked by match quality, object class and distance; arrow keys change the selection, Enter or Space jumps to it, Escape cancels. A breathing ring or an edge arrow marks the selected target before you commit to the jump. The HUD also names the field that matched — `英文`, `拼音`, `拼音首字母` or `中文名` — and underlines the matching characters.

> **Note:** type-to-search is present in the current source tree and will be included in the next tagged release. The binaries attached to `v0.1.0` were built before that change. The screenshot above predates the match-reason line.

### Speed-of-light demonstration

![Golden translucent light membrane expanding from the Sun with a brighter wavefront](docs/screenshots/light-speed.png)

The light-speed demo emits a golden translucent membrane from the Sun. The radius equals elapsed time multiplied by the speed of light, and a brighter band marks the advancing wavefront. The side panel reports how far the light has travelled and which objects it has already reached.

### Solar surface

![Close-up of the Sun at the Solar Surface preset](docs/screenshots/solar-surface.png)

The **Solar Surface** preset places the camera just outside the photosphere. At this scale the readout switches to kilometres and the scale bar shows the light travel time across the screen in seconds.

---

## Getting started

### Prebuilt binaries

Version `v0.1.0` is published on the [Releases page](https://github.com/davelet/fake-star-system/releases/tag/v0.1.0) with three binaries:

- `fake-star-system-windows-x86_64.exe`
- `fake-star-system-linux-x86_64`
- `fake-star-system-macos-aarch64`

Download the binary for your platform, make it executable on Unix-like systems, and run it. The program opens a fullscreen, borderless, non-resizable window.

### Running from source

On Windows, double-click `run.bat` in the project root. It compiles a debug build and starts the application fullscreen; double-clicking it again while the program is running will not spawn a second instance. The debug build keeps a console attached, which is useful for diagnostics.

From a terminal:

```bash
cargo run
```

For a faster, console-free executable:

```bash
cargo build --release
```

Press `Esc` or click **关闭 (Esc)** in the upper-left panel to exit. The release build uses the Windows GUI subsystem, so it does not open a black console window; the trade-off is that diagnostic output written to stderr is discarded in release mode.

### Toolchain notes

The repository pins `stable-x86_64-pc-windows-gnu` in `rust-toolchain.toml`. This is a machine-specific workaround: the development machine has no Visual Studio installation and its `PATH` contains a PortableGit `link.exe` that is not the MSVC linker. CI is not affected — the workflow installs the official stable toolchain for each platform and overrides the local pin.

### Crash logs

If the program panics, a report is written to the first writable location among:

1. `%LOCALAPPDATA%\fake-star-system\crash.log` on Windows, or `$XDG_STATE_HOME/fake-star-system/crash.log` on Linux
2. `fake-star-system-crash.log` next to the executable
3. the system temporary directory

Logs are capped at 1 MiB and overwritten from the beginning when they grow beyond that, so repeated crashes cannot fill the disk.

---

## Navigation and interaction

The camera is an orbit camera around a movable look-at point. You can rotate, pan and zoom continuously; there is no discrete "level" change when crossing scale boundaries.

| Action | Input |
|---|---|
| Orbit | Left-drag: horizontal for azimuth, vertical for elevation. The elevation does not stop at the poles: dragging past ±90° folds over to the other side, so the sky can be turned over indefinitely |
| Pan | Shift + drag, right-drag, middle-drag, or the arrow keys |
| Zoom | Mouse wheel, trackpad scroll or pinch; anchored under the cursor |
| Quick zoom | `+` and `-`; `0` returns to the Inner Solar System preset |
| Preset views | Buttons in the lower-left panel |
| Body list | Click any name in the right-hand panel to fly there: bodies are framed with the Sun, galaxies by their own disk |
| Right-click jump | Right-click a body label or marker for a smooth close-up; right-click a galaxy to pull up to about five disk radii, where its spiral arms fill the view |
| Solar System direction | When the Solar System leaves the frame, a small round badge sits on the canvas edge pointing toward it, labelled with the distance (and "behind" when it is behind the camera); click it to swing the view around the current target until the Solar System is back in frame, keeping the distance |
| Orbit hover / jump | Hover an orbit to highlight and name it; left-click to fly to the body on that orbit |
| 3D gizmo | Hover the lower-right axis widget to read world coordinates; click an axis to move the look-at point, click its centre to return to the Sun |
| Type-to-search | Type letters anywhere; Enter/Space to jump, arrows to change selection, Esc to cancel |
| Clean map | `Tab` toggles a distraction-free view: every panel, hint, scale bar and gizmo disappears, while object and zone labels stay so you can still identify what you are looking at. Camera controls (drag, wheel, arrow keys, `+`/`-`, `0`) still work; press `Tab` again to restore the interface |
| Exit | `Esc`, or the **关闭 (Esc)** button. On desktop this always closes the kiosk window; in the browser (where a script cannot close a tab) `Esc` is tiered instead — first press collapses the panels into the clean-map view, the next exits browser fullscreen (roadmap B2) |

A two-second opening camera move pushes in from the eight-planet overview to the inner solar system. Any drag, zoom or preset click interrupts it immediately.

### Type-to-search in detail

There is no text input box. Key events are read from the global egui event stream, so the first letter starts a session directly. Each catalogue entry in `data/world.json` carries two search keys: `en` for the English name and `py` for the pinyin syllables (`huo xing`). Pinyin initials are derived from those syllables at startup, so `mars`, `huoxing`, `hx` and even `火星` typed through a Chinese IME all resolve without a hard-coded index.

Matching has five tiers: English prefix, pinyin prefix, onset (the start of a word or syllable, which covers exact pinyin initials such as `hx` → 火星), substring, then subsequence. A single-letter query stops after the onset tier: `a` sits inside almost every pinyin syllable, so allowing substring and subsequence there would return nearly the whole catalogue instead of a shortlist. It also ignores one-character words, so the companion designator `A` in `格利泽 15 A` cannot be summoned by a bare `a`. Within the three prefix tiers the shorter search key wins, which is what keeps `yinhe` on 银河系 rather than the longer 银河系中心 and `xiannv` on 仙女座星系 rather than the star 仙女座 υ; after that, results are sorted by tier, object class (Sun, planet, dwarf planet, asteroid, moon, exoplanet, probe, star, galaxy, region, view) and heliocentric distance, so the most prominent objects surface first.

The HUD prints why the selected entry matched — `英文`, `拼音`, `拼音首字母` or `中文名` — and underlines the exact characters responsible, so a surprising hit explains itself instead of making you guess. A character that would empty the result set is rejected and the query flashes red, which keeps the search out of dead states. Repeated key events from holding a key down are ignored.

During a search, navigation keys are consumed before the camera's input handler sees them, so arrow keys never move the scene while you are changing selection. A mouse press cancels the search and is swallowed for that click, preventing "click away to dismiss" from also moving the look-at point. The HUD's rectangle is registered as a panel, so hovering it does not trigger canvas hover effects.

### Light-speed demonstration

The demo is off by default because it is an animation rather than a layer. The lower-left panel contains the toggle, six speed steps (`1x`, `1 thousand x`, `1 million x`, `100 million x`, `10 billion x`, `1 trillion x`), an **自动跟踪** (auto-follow) button and a **暂停 / 继续** (pause / resume) button.

- **Auto-follow** keeps the expanding ring inside the viewport. Each frame it computes the camera distance needed for the current radius, pulls the camera back only when necessary, and re-centres on the Sun. Mouse drags, wheel zoom, arrow-key movement and click-to-jump all exit follow mode; clicking the button again re-fits the ring immediately.
- **Pause / resume** freezes the light travel time while leaving the membrane visible. Restarting the demo resets it to the playing state.

The readout panel also shows two permanent scale facts: how much time light takes to cross one pixel, and how long it takes to reach the edge of the screen.

---

## Display layers

All switches live in the lower-left panel.

- **Ecliptic membrane** (on by default): a nearly transparent plane that fogs slightly at grazing angles. It is suppressed inside 0.05 AU so that close-ups are not washed out by a plane spanning ±2400 AU.
- **Orbits** (on by default): a single layer shared by planets, dwarf planets, major moons, exoplanets and Parker Solar Probe. Lines are sampled from the same Keplerian elements that position the bodies, so a body always sits on its own curve. Hovering names and boldens a line; clicking jumps to the body. The picker handles both tiny circles only a couple of pixels wide and giant arcs whose centres lie far outside the screen.
- **Labels**: names plus distance or diameter, with rectangle avoidance and distance-based fading. Distant labels dim to about 15% opacity so they do not bury nearby objects.
- **Moons**: Luna, Io, Europa, Ganymede, Callisto, Titan, Triton and Charon. Moon list distances are measured from the parent planet, not from the Sun.
- **Exoplanets** (on by default, own switch): 338 confirmed planets on 184 host stars, drawn as small spheres on Keplerian loops around their star's marker. Semi-major axes, periods and radii are real measured values (radii estimated from mass when only a mass is known); the orbital orientations are illustrative because inclinations and nodes are mostly unknown in reality. Jumping to a host star frames the whole system (outer orbit × 1.35) instead of the stellar surface, and the label note reports the planet count and how many sit in the habitable zone.
- **Starfield**: a spherical shell of stars plus a soft Milky Way band that breathes slightly during large scale changes. The band is what the Milky Way looks like from inside; it fades out as the camera leaves the disk.
- **Galaxies**: the eight extragalactic members of the Local Group are drawn as disks lying in their real planes, not as balls. Position angle, apparent axis ratio and which side is nearer come from the catalogue, so Andromeda shows its 3 : 1 ellipse with the near side tilted towards the viewer. Spiral arms, dust lanes, the bulge and HII regions are computed per pixel, so they resolve as you approach and compress to a small glowing spot with a core when far away. Below half a pixel a galaxy becomes a labelled dot again. The Milky Way itself only appears once the camera is outside its disk.
- **True size**: bodies are drawn at their real radii. When they fall below a pixel, markers use a logarithmic size mapping from 1.0 to 3.3 px; Earth, for example, is about 2.2 px with a faint halo.

### Adaptive quality

The lower-left panel has a **画质** row: **自动 / 流畅 / 均衡 / 精细**, with auto as the default. Auto reads the GPU adapter reported by wgpu (software, integrated or discrete), `available_parallelism()` and the physical pixel count of the fullscreen canvas to pick a starting tier; the pixel count is refined on the first frame once the window size is known. It then watches a 30-frame sliding window of frame times: sustained averages above 40 ms (25 fps) step the tier down, sustained averages below 20 ms step it back up, never above the tier the hardware probe chose. The 40 ms floor sits above the 33.3 ms frame time of a 30 Hz-capped display, so Battery Boost, 30 Hz external monitors, remote desktops and Windows power-saving modes stay on their hardware tier instead of being mistaken for a stall. Long gaps are ignored, since egui only repaints while something is moving. Hovering **自动** shows the detected core count, megapixels and baseline tier.

The tier only changes how much is **drawn each frame**: the stride over the 4,610 decorative sky stars and the 40,000 asteroid-belt points, the sampling density of every orbit polyline (planets, probes, moons and exoplanets), and the resolution of the offscreen 3D target (65% / 85% / 100%, scaled back up by a linear filter). Belt points are sized in offscreen pixels (`BELT_POINT_PX * px_scale`), so they stay 1.8 px on screen in every tier despite the lower target resolution. `World` and the search catalogue stay complete, so search results, the body list, jump framing and the catalogue counts are identical in every tier — `build_scene_with(Params, …)` lets the headless tests compare tiers without touching the global atomic. **精细** uses the original, unthinned values, so a fast machine sees exactly the same image as before.

---

## The scale ladder

The `0` key and the preset buttons move through more than twelve orders of magnitude:

- **Solar Surface** — the photosphere fills half the screen; scale in kilometres.
- **Inner Solar System** — Mercury through Mars, Luna, and the eccentric orbit of Parker Solar Probe.
- **Eight Planets** — Neptune at 30 AU, with the major moons and the outer dwarf planets.
- **Kuiper Belt** — 30–50 AU.
- **Heliosphere / Voyagers** — the termination shock at 94 AU, heliopause at 120 AU, Voyager 1 at 173.1 AU (about one light-day), Voyager 2 at 144 AU and New Horizons at 64 AU.
- **Oort Cloud** — 2,000 to 100,000 AU.
- **Nearby Stars** — every known planetary system within about 65 light-years (20 pc), plus landmark systems farther out (TRAPPIST-1 at 40 light-years, TOI-700, K2-18, the Kepler Earth-cousins and Kepler-90): 205 stars carrying 338 exoplanets, 75 of them in the habitable zone. Proxima Centauri at 4.25 light-years is still the first entry, and it now shows its planets b and d.
- **Galactic Landmarks** — the Pleiades, Orion Nebula, Deneb and the Galactic Centre at 26,670 light-years.
- **Local Group** — the Milky Way as a disk with a D25 isophotal diameter of 87,400 light-years (the same measure the other galaxies use), the Large and Small Magellanic Clouds at 160,000 and 200,000 light-years, the Sagittarius and Sculptor dwarfs, and the Andromeda group (M31, M32, M110) at about 2.5 million light-years plus M33. Use the body list or type-to-search (`m31`, `andromeda`, `xiannvzuo`) to fly to one.

### Exoplanets

Every confirmed planet on record around other stars is in the catalogue: 338 planets on 184 host systems, drawn wherever their host star sits on the scale ladder. The orbital data (semi-major axis, period, radius or mass, eccentricity) and the stellar coordinates come from the NASA Exoplanet Archive `pscomppars` table; `tools/gen-exo-data.mjs` fetches the archive and merges it into `data/world.json` with Chinese names, pinyin search keys and one-line notes. Orbital inclinations and nodes are set to illustrative values (the real ones are mostly unmeasured), and unknown radii are estimated from mass with a mass–radius relation. Seventy-five of the 338 are tagged as sitting in their star's habitable zone (insolation between 0.25 and 1.8 Earths) and said so in its note.

### Spacecraft

Three deep-space probes use static sky positions and estimated 2026 distances: Voyager 1, Voyager 2 and New Horizons. Parker Solar Probe is different. Its orbit uses published elements (a = 0.388 AU, e = 0.8814, i = 3.4°, period about 88 days, perihelion 0.046 AU, aphelion 0.73 AU). The phase is anchored to the 30th perihelion on 2026-12-01; the node and argument of perihelion were solved from an observed RA/Dec position and are locked by tests. This is an approximate ephemeris, not a precision Horizons solution.

When any probe is close enough that its long edge exceeds 16 px, its triangular marker is replaced by a schematic line drawing: Voyager gets a parabolic antenna, decagonal bus, boom and science platform; New Horizons gets its large dish and side-mounted RTG; Parker gets its heat shield, bus and small wings. These are screen-oriented illustrations, not rendered 3D models.

---

## How it is built

| File | Responsibility |
|---|---|
| `data/world.json` | Single source of truth for bodies, moons, probes, stars, exoplanets, the Milky Way, galaxies, zones and shells |
| `build.rs` | Gzip-compresses and embeds the JSON at build time, validating its syntax |
| `src/world.rs` | Runtime decompression, RA/Dec to ecliptic conversion, Kepler solver, distance and light-time formatting |
| `src/typeahead.rs` | Search catalogue, tiered matching (English / pinyin / initials / Chinese name), session state and the HUD |
| `src/quality.rs` | Hardware probe, quality tiers, frame-time governor and the render-side thinning parameters |
| `src/linalg.rs` | f64 vectors and matrices, `look_at` and perspective projection |
| `src/camera.rs` | Orbit camera, cursor-anchored zoom, smooth flights, timed camera moves and light-ring fitting |
| `src/render3d.rs` | wgpu offscreen pipeline for spheres, lines, the ecliptic membrane, the light disk and transparent galaxy disks |
| `src/draw.rs` | Scene assembly plus overlays: label avoidance, sub-pixel markers, orbit picking, gizmo, scale bar and hit testing |
| `src/sky.rs` | Background star shell and Milky Way glow |
| `src/app.rs` | Input handling, floating panels, presets, intro camera move, light demo and type-to-search wiring |
| `src/main.rs` | eframe entry point, fullscreen window configuration and panic hook |

A few implementation choices are worth calling out:

- **Data first.** Editing `data/world.json` and rebuilding is all that is needed to change the catalogue. The JSON (about 175 KB with the exoplanet tables, which `tools/gen-exo-data.mjs` refreshes from the NASA Exoplanet Archive) gzip-compresses to about 31 KB inside the executable.
- **Search keys are data.** Every catalogue entry carries `en` (English name) and `py` (pinyin syllables, space separated). Pinyin initials are derived from the syllables at startup, so there is no separate initials field and no pinyin crate. An entry missing these fields still appears in the body list but cannot be found by typing.
- **Quality is a render budget, not a data filter.** Startup is cheap (about 31 KB of gzip, parsed once); the cost is rebuilding and uploading the scene every frame. `src/quality.rs` therefore thins only the per-frame draw data, leaving the catalogue and all search / list / jump behaviour untouched.
- **Procedural surfaces.** No textures are shipped. Earth's continents and ice, the mottling and polar caps of rocky worlds, and the zonal bands of gas giants are computed in `SPHERE_WGSL` from object-space coordinates.
- **Procedural galaxies.** Each galaxy is a single quad lying in its disk plane; `GALAXY_WGSL` shades it from disk coordinates, so arms, dust lanes and the bulge keep the correct perspective at any tilt. The orientation is derived in `src/world.rs` from `pa_deg` (position angle), the apparent axis ratio (which gives the inclination of a thin disk) and `near_sign` (which half is closer to us). `shape` selects one of four looks: `spiral`, `magellanic`, `elliptical` or `dwarf`. The `milky_way` entry instead takes the Galactic pole (`pole_ra_h` / `pole_dec_deg`) and a physical `radius_ly`.
- **Two membrane pipelines.** The ecliptic membrane and the golden light disk use separate wgpu pipelines. Turning off the ecliptic membrane or entering a close-up does not affect the light demo.
- **Distance formatting.** Units switch at non-overlapping thresholds: kilometres below 0.01 AU, AU from 0.01 to 100 AU, comma-grouped AU from 100 to 10,000 AU, tens of thousands of AU up to one light-year, light-years from 1 to 10,000 light-years, then 万光年 (ten-thousand light-years), which keeps galaxy distances readable (`254 万光年`).

---

## Quality checks and releases

```bash
cargo fmt --check
cargo clippy --all-targets
cargo test
```

All three pass on the current tree (167 tests). Note that local clippy version matters: a lint added in Rust 1.100 flagged an older `chunks_exact_mut` call that Rust 1.97 accepted, so it is worth checking with a toolchain close to CI before tagging.

GitHub Actions (`.github/workflows/ci.yml`) runs the quality gate (fmt / clippy / test plus a wasm32 `cargo check`) on every branch push and pull request, followed by a `trunk build --release` (wasm bundle, size check) and a Playwright Chromium smoke test served under a repo sub-path (first frame, non-empty pixels, canvas auto-focus, input path). A `v*` tag additionally builds release binaries for Windows x64, Linux x64 and macOS ARM64, uploads them as artifacts, creates a GitHub Release and attaches the three binaries, and deploys the web bundle to GitHub Pages. The release jobs depend on every gate, so a red gate never produces a release; the Pages deploy depends only on the two web gates, so one broken platform build cannot block the site. Web deployment and rollback are documented in [docs/web-deploy.md](docs/web-deploy.md). A release is therefore produced by:

```bash
git tag v0.4.0
git push origin v0.4.0
```

Releases up to `v0.4.0` (adaptive quality tiers) are published with all three binaries.

---

## Roadmap and progress

Long-term direction lives in [docs/roadmap.md](docs/roadmap.md) — the 2027 plan to make the whole experience open from a single URL in a WebGPU browser (A/B/C/D work packages, quarterly targets, metrics and risks). The current status of each work package is tracked in [docs/progress.md](docs/progress.md).

---

## Known limitations and possible next steps

- Positions are Keplerian approximations, not a full ephemeris. Planetary precession and spacecraft trajectory changes are not modelled.
- Parker Solar Probe's orientation angles were solved from a single observation and are only as good as that observation; replacing them with JPL Horizons osculating elements would require updating the orientation test as well.
- Sphere surfaces are procedural approximations intended for legibility, not photometric accuracy.
- There is no persistent text search field yet — the type-to-search HUD is intentionally transient. A search box with clipboard paste could be a future addition.
- Possible future work includes a high-precision ephemeris via `hifitime`/`anise`, installable packages through `cargo-packager`, and the browser (WebAssembly/WebGPU) port tracked in [docs/roadmap.md](docs/roadmap.md).

The project is a visualisation and exploration tool. It is not an astrodynamics engine, and its distances for interstellar probes are estimates for the 2026 timeframe rather than live telemetry.
