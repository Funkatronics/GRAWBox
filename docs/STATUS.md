# Status

Updated 2026-12-06. "CPU runs" are automated runs drawn on the CPU, used until 2026-11-29; "tester" is a person on a real
GPU. Since 2026-11-30 automated runs use a real GPU too.

## Real GPU runs (from 2026-11-30)

- **Agent playtests** (#87): progress is read from the game's memory, not captures. In GRAW 1's training
  a script block's text turns from reversed to readable as its state runs, so far as seen
  (`cargo xtask live states`, `live wait --state`). Once, polling the blocks found by a first scan missed
  a state `states` showed as entered, cause unknown; the wait rescans. A tracked plan
  (`tools/plans/graw1-training.txt`, run with `cargo xtask live playtest`) plays GRAW 1 training from its start to
  objective 6's heal instructions in about 9 minutes; the heal is not done yet. How to run it and the known problems:
  `docs/AGENT-PLAYTESTS.md`. Reaching objective 6 makes the squad bugs testable (#9, #55).
  2026-12-06 (#90): the plan's actions wait on the game, not on timers (nine `settle` pauses of 1 to 5 s remain where
  nothing to wait on is known yet): weapon and grenade choice, kit menus, rockets
  and the start menus read from HUD and menu nodes in memory, the truck walk from a script state. The tactical map
  is still read from captures (its pan not found in memory). All four fallback blocks were run once with their
  first try skipped (`--skip`) and reached their states. Problems 4, 5 and 9 remain open. At times the game's
  presents were held to 133 to 200 ms a frame for many minutes (cause not found) and runs failed on timing; check
  the frame times in `run.log` before reading a failure.
- Findings from CPU runs (0.2 to 2 fps) are suspect where timing matters: frame cap, stalls, HUD and loading
  behaviour, scripted input. Check them again before building on them.
- Both games run at a steady 60 fps at 1280x720 in their first gameplay saves, the GPU about half busy. A remote
  session can hold presents to about 30 fps: measure frame rates on a local display.
- Test runs: `cargo xtask live` (start, press, shot, wait, stop) drives a game step by step, a press at a time,
  with a capture to decide the next; peek, poke, scan and states read and write the game's memory (#87); the autopilot driver reads presses from a file while the game runs. The timed
  pad scripts are not used any more. Runs are at 1280x720 unless the work needs more, with `grawbox-recipes.bin` beside the program
  (otherwise every shader compiles when first drawn) and a cache folder.
- Renderer options come from `GRAWBOX_<NAME>` in the environment (`GRAWBOX_NATIVE_HUD_TRACE`,
  `GRAWBOX_NATIVE_CAPTURE_DIR`), not the command line. `draw-debug.txt` in the capture folder takes a number: 16 logs
  the next frame's draws.
- The training saves don't show the whole HUD: the tutorials lock reload, prone, grenades and more until their part.
  GRAW 1's helicopter save reaches the first mission's landing in about three minutes. The tac map does open in GRAW 2's
  training.
- **Pause flicker (#7):** GRAW 1 after the landing, paused: single-frame streaks across the sky (violet, yellow),
  caught by the glitch catcher (`GRAWBOX_NATIVE_GLITCH_CATCH=<prefix>`). In one run (with the draw log from #64)
  they came every 210 frames, each on the first frame of a run of three depth-only boxes the game draws every ~35
  frames (occlusion query proxies: VS 787062ED, no pixel shader, 36 indices over 8 vertices); in another the gaps
  were 33 to 108 frames, no draw log there. Without a capture folder (no debug polling) the gaps are all multiples
  of 42 frames: the paused 14-frame pass (418 draws on the depth target `10000410` instead of 87/237) and the three
  kinds of paused frame. The draws' inputs repeat, and the SDK's fake query answers are consistent through the pause.
  Not the cause: the query value (100000 doesn't stop it), the boxes' own draws (skipping them doesn't), the
  polling. Answering every query with 1000 turns the world mostly black (maybe #11 too). Next: what the 14-frame
  pass writes that the flash frame's draws read.
- **Ultrawide HUD (#55) and tac map (#61):** open PRs waiting for a player test. HUD pieces move with their side of
  the picture (640 / k - 640 pixels), menus stay centred (the games' menu button and list classes: GRAW 1 0x82001428
  and 0x820007B8, GRAW 2 0x820A54C8 and 0x820A4DE8). The map is a 3D view in a 768x598 viewport at 512,64; its
  viewport is narrowed instead of stretched once the game has copied it out, and the camera hooks leave views with
  its aspect (768/598) alone; every other view gets the wide aspect and the field of view setting.
- **Also waiting for a player test:** frame rate setting, 60 or Unlocked (#65); GRAW 1 menu X and Y key caps (#73).
  The draw log for #7 (#64) is built and checked, left for the owner to merge.
- **Leaving campaign mode (GRAW 1) or single player mode (GRAW 2) hangs** on a black window (#74): the game asks
  to launch another title, the SDK terminates it and never reports the exit, so its Restart / Exit prompt never shows.
  Quit game in the pause menu is fine. #80 restarts the program instead (back at the campaign or single player menu);
  closing to the launcher would be one line per game. The owner picks.

## Where it stands

- Both campaigns (GRAW 1 0.0.2.1, GRAW 2 0.0.4.1) start directly, without the front end, on ReXGlue SDK 0.11 and reach
  gameplay. Neither has been played through.
- The **native renderer** is the default; **F9** switches to the emulated one. See `docs/RENDERER.md`.
- Tester, at 4K: GRAW 2 runs locked at 60 fps with flat frame times. GRAW 1 looks good, with a few hitches.
- Cross-Com works in both. Shadows match the emulated renderer. GRAW 2's horizontal line and the ghosting are gone.
- Haze redone (`native.haze`), random drift as its motion. Ambient occlusion and sharpening work in both, off by default.
- Keyboard and mouse work in gameplay in both (tester), with key caps in the prompts (GRAW 1: partly).
- Open work is tracked in GitHub issues; this file keeps findings and the state of things.
- **Playtest reports** (#31): F10 in a game writes `reports\<time>\` beside the log (log tail, screenshot, frame stats
  tail, system info, keys; paths and names scrubbed). The launcher's "Report a problem" packs it with settings and saves
  and opens the playtest issue form. Every build has an id from `git describe`, logged at start and in reports.
- **Shader stutter** (#1): hitch lines in the log name their cause; "Wait for new shaders" can be turned off (tester:
  much smoother, brief pop-in). Recipes (`cargo xtask make-recipes`, `grawbox-recipes.bin` beside the program) plus the
  games' own shaders from `NewYetiShadersX360.sdf` warm pixel stages before play; on a real GPU the fresh-cache shader
  waits went from 116 ms to 16 ms. Drawn shaders patched from disc ones are rebuilt from the .sdf too: the recipe keeps
  the disc entry and XOR deltas of the patched dwords, checked against the drawn hash. From an hour's soak of each game
  (CPU runs): GRAW 1 501 recipes, 98 of 104 vertex and 142 of 287 pixel shaders as patches; GRAW 2 566 recipes, 168 of 180
  vertex and 139 of 312 pixel. The rest matched no disc shader and are still built when first drawn.
  Whether recipe files ship in releases is the owner's call; `cargo xtask release` takes `private/recipes/<game>.bin`.
- **Long stalls** (#34): the game thread waiting for other game threads (WaitForMultipleObjects in what looks like the
  main loop, `sub_822451F8` in GRAW 1). The stall sampler logs where the game thread was and which other threads were
  busy; the next playtest should say what the main thread waits for.
- **Review backlog** closed: launcher save times read every 2 s and a Classic keys button (#26, #28); key caps
  redrawn when a prompt sheet streams in (#23); SDL pads switch prompts back to buttons (#24); pointer hiding only
  on the game's window (#25); the present fits 16:9 again (#27); each wheel notch one timed press (#29).
- GRAW 1 prompts (#12): the menus' X and Y are 32x32 textures of their own (load list, controller screen; #73). The
  trigger and BACK sheets don't load in the first 650 s of training or in the menus, so they weren't
  found yet. `GRAWBOX_NATIVE_PROMPT_DUMP=<folder>` dumps the small textures to look for them.
- **DRED** (#8): the game turns on D3D12 Device Removed Extended Data at start (`GRAWBOX_DRED=0` turns it off; the start
  line says which). A lost device now logs its reason, the GPU's last operations and any page fault, in both renderers.
- **HUD size** for GRAW 1 (#17, draft #48): scaling the GUI map works in gameplay (world markers stay on target), but
  menus and their full-screen backgrounds shrink too, and the pause menu's scissor isn't scaled. A world-camera check
  doesn't separate them (GRAW 1 sets one up behind the front-end menus). Parked.
- **Frame cap** (#2): GRAW 2's wait at 0x82101798 is a per-frame worker loop on an event set by `sub_82101228` and
  `sub_82101E88`; the SleepEx(0) callers are yields, not a limiter. Details on the issue; needs a real-GPU trace.

## Open

- **GRAW 1: flicker and corrupted graphics while paused**, started by switching to another window; stays after returning and
  ends when unpausing (tester). Not reproduced in CPU runs: pausing, minimizing, restoring and changing focus, windowed and
  fullscreen, stayed clean. Not seen in GRAW 2. It stops while the snipping tool is open, so there is no capture. The
  tester's log shows the paused game drawing steadily at 60 fps, with the game thread's wait for the renderer dropping
  from 13 ms to under 0.3 ms partway through the pause. Suspects: a race between the threads, the post-processing, the
  presents; the `FLICKER-*` test scripts each rule one out.
  Now seen in GRAW 2 too, and it goes away while a capture is taken: timing, not content. GRAW 1's paused frames alternate
  between three kinds (shadow cascades refreshed in turn).
- **Releases:** v0.1.0, 2026-11-25, from 63c2e1a. v0.2.0, 2026-11-26, from 349535c on prod (field of view, ultrawide,
  HUD layout, saves in the launcher).
- **Pause flicker, details (tester):** fast, moving, polygonal flashes, mostly bright green, sometimes blue, against the
  sky; starts after a few seconds paused (alt-tab is not needed); native only. Not changed by: GPU serialized, one
  submission per frame, texture capture order off, haze off or original, 720p, general resolves, a vertex copy for
  every draw, one thread, post off, vsync off. Not seen in CPU runs (paused GRAW 1 training, 5 captured frames).
  A phone video (GRAW 1 training street, paused) shows single-frame vertex explosions from the screen centre: a
  yellow-green beam into the sky, a magenta polygon over the horizon. Not changed by hashing whole shaders (e48f150).
  GRAW 1 issues no LOAD_ALU_CONSTANT there. Parked until it can be tested at full speed on more systems.
- **Locked at 60 fps** in both games, also with the guest vblank at 120 Hz or 1 kHz (`--gpu.vsync=false`). The games sleep in
  1 to 10 ms steps on worker threads; the busiest untimed wait is at 0x82101798 (GRAW 2), about 60 a second. What it waits
  for is not known yet. `REX_TRACE_WAITS=1` (local SDK change, not committed) logs waits by caller. CPU runs are too slow to measure.
- **GRAW 1: shadow triangles in the air** by some barrels, seen in one run and not again; not on emulated then. Transient.
- **One GRAW 1 squadmate loses weapon, outline and marker** together. Not frame rate or occlusion queries. graw360 #7.
- **GRAW 1 world went mostly black** once, late in the first mission, on the emulated renderer. Cause not known.
- **GRAW 1: dark polygon in the sky** (helicopter scene), moving with the camera. Seen on the emulated renderer, and in
  v0.1.0 on native too, so probably not a renderer bug.
- **F9 crashed GRAW 1 once** (v0.1.0, RTX 4090, after about 7 minutes on native): the emulated renderer's D3D12 device was
  lost 0.1 s after the switch (first error: Map of a new upload buffer). Native presented fine up to the switch. Earlier
  F9 presses in the same log, a few seconds apart, worked. The removal reason is not logged; log it (and DRED) first.
- GRAW 1 hitches: need longer and repeated play.
- Keyboard and mouse: keys 1 and 2 are d-pad left and right (the tester's choice), 3 and 4 up and down, Q weapons, Tab map.
  Wanted: 1, 2 and G going straight to the primary weapon, secondary and grenades, and one key that cycles all Cross-Com
  assets; the games' lists do not wrap, so both need the games' own state. The mouse does nothing in menus.
  B held and the d-pad scroll the weapons; a tap goes back to the last. There is no sprint.
- GRAW 1 prompts still showing the pad: triggers, BACK, in-text icons; X and Y in play if they differ from the menus'.
- Native renderer: no occlusion queries (a fixed count is reported); Vulkan not brought over; system dialogs not tested.
- **Field of view: done for both games** (games/*-campaign/src/camera.cpp, launcher slider 75 to 150 %, both checked in
  CPU runs at 130 %; GRAW 1: sub_8212B298 called from sub_82181F58 at 0x82181FEC, camera at view+592). GRAW 2 builds each view's projection in sub_82351AB8 with sub_8232F0D0 from the camera object at
  view+604: +72 four times the vertical half angle (1.5 to 1.6 in play), +76 near 0.1, +80 far 2100, +88 a 4x4 with
  rows right, forward, up, position. sub_823CFA98(camera, view+24) makes the view matrix; the view-projection and
  frustum planes follow from it, so culling matches. The main view object was 0x40280FB0 in every run.
  GRAW 1: the same design (sub_8212B298 from sub_82181F58 at 0x82181FEC, camera at view+592, constant 0x8209AE90).
- **Camera distance** (GRAW 2, wanted): moving the camera back along its forward row inside sub_823CFA98 works
  (1.5 m in CPU runs) but goes into walls: at the first mission's start the eye ends inside the low wall behind the player
  and the lower half of the picture is black. The game's camera controller keeps the eye out of walls, so the distance
  has to change there. Next: watch the camera position (+88) for the writer (hardware breakpoint, as below) and walk
  up to the controller's distance.
- **Ultrawide: first version for GRAW 2** (launcher Aspect ratio: 16:9, 21:9, 32:9, display; checked in CPU runs at 21:9 in
  a 16:9 window, letterboxed). The camera gets the aspect with its vertical field of view kept (camera.cpp, also
  view+600); the game still draws 1280x720 squeezed across, and the native renderer stretches it back when it
  presents (--graw_native_aspect). Culling and the HUD's world markers follow the camera, so they line up.
  Menus and HUD: the GUI's pixel-to-clip map (sub_8237C410 -> sub_82591FA8, c0..c3) is scaled across by 16:9 over
  the aspect about the middle (camera.cpp), so menus and HUD keep their shapes in a 16:9 area in the centre (checked
  in CPU runs at 21:9, front end and play). World markers are drawn apart from that map and stay on their targets.
  The GUI's widgets sit at fixed 1280-wide positions: a wider root (+0x20 of the root sub_826B57A8 draws) does not
  move them, so HUD at the screen edges would need moving widgets one by one (a per-draw squeeze, stashed locally,
  split menu buttons).
  Left: the picture has only the 16:9 image's pixels across (later: a draw scale per axis); the emulated renderer
  shows the squeezed picture (F9 is a test feature); world markers, the aim reticle and target highlights come out
  stretched across (user report): they need narrowing about their own centres. GRAW 1 done the same way (aspect at
  view+588; GUI map from sub_8216EAA0 via sub_824C87D0 at 0x8216EB3C; checked in CPU runs at 21:9); its loading-screen
  logo is stretched too (another path).
  User report (GRAW 2, ultrawide): yellow objective squares correct; aim reticle, red enemy highlights and the tac map
  stretched across; the loading screen (black, small round logo bottom right) stretched, low priority. Measured in
  CPU runs at 21:9: reticle ticks 42 px from the middle across, 30 up and down (16:9: 42 both). Cause: the reticle is drawn
  with its own fixed 16:9 projection in c4..c7 (c4.x 1.125, c5.z 2; the main camera's draws carry the wide one). The
  native renderer now scales the x row of any draw whose c4..c7 projection is 16:9 on a wider picture (draw.cpp,
  OverlayIs16x9): reticle checked square in CPU runs.
  Tester (e4e9102, real GPU, ultrawide): fully playable in both games. Reticle, target outlines and GRAW 2 intel
  (objectives, ally and enemy highlights, direction arrows) correct; GRAW 2 intel uses the whole wide picture. Stretched
  HUD option works. Left: tac maps stretched in both games (tolerable); GRAW 1 intel markers and arrows stay inside the
  16:9 area, also with the stretched HUD (fine, not ideal); loading screens stretched. GRAW 1's HUD is crisp but too
  big at 3840x1600 (GRAW 2's lighter design looks right): when the HUD layout is next worked on, look at a HUD scale
  too, at least for GRAW 1 if it is a reasonable lift (the GUI map in sub_8216EAA0 could scale both axes).
  hud_layout setting (launcher "HUD on wide screens"): edges (default, experimental: each HUD element at its nearest
  screen edge, menus centred), centered or stretched.
- How the camera was found, for GRAW 1 and the distance: a debug probe in the native renderer logs projection-shaped
  VS constants with the draw's guest back chain; the projection is then found in memory, and a hardware write
  breakpoint (Dr0 on the host address of the guest float, set from a helper thread) gives the writing host address,
  which kPPCFuncMappings turns into the guest function. memcpy (sub_824B2BC0) shows up as a writer; hook it to get the
  source. Debug hooks die in pointer walks without VirtualQuery checks. Not committed; rebuild as needed.
- Not tested: drone and squad feeds beyond the first mission, later missions. GRAW 1 loads its saves; returning
  to the front end hangs (#74).

## Findings worth keeping

- GRAW 1 HUD blend jump table: override at 0x821B9164, graw360's labels moved by -0x78. Jump tables checked against the loaded
  images: GRAW 1 388, GRAW 2 440 and 820 in the AI module, 0 wrong.
- GRAW 2 loads `AI_X360_F.xex` as a module with guest path `ai_x360_f.xex`. setjmp/longjmp are named in its manifest, and 53
  functions the scanner missed, from tables in the loaded image; 14 uncertain ones are left out. GRAW 1 has the same
  setjmp pair, not declared; its identified callers are the shader compiler.
- The `.xexp`/`.exep` updates must sit beside their executables, for translation and at run time.
- `app.cache_root` is empty by default, which keeps no shader cache.
- `patches/rexglue-0.11.0-freed-page-resolve.patch` (graw360 issue #1) fixed GRAW 1's HUD noise.
- A driver module must call `rexglue_link_host_allocator`, or the program dies with heap corruption.
- Translate before CMake configures, or the sources are left out. A build caches the SDK's path: `cargo xtask build` sets it.
- Buttons, GRAW 2 from its control screen: LT aim, RT fire, LB engagement mode, RB camera side and command view, BACK map,
  left stick press stance, right stick press scope, d-pad left/right speaker, up/down orders, A reload and fire mode, B weapons,
  X vision, Y action. GRAW 1 the same by its Options > Controller screen (configuration A), except RB is listed only
  as camera side; a tap of B swaps weapons.
- The haze pass mixes the picture, by 1 / depth / 1000, with a blurred 256x200 copy and a displaced copy. The displacement is
  worked out on a 32x16 grid with a frequency that grows with time, so that it is noise there.
- GRAW 2's shadow atlas is 1024x1024 `k_16_16` with three mip levels, each a resolve with exponent bias -5. Its shaders' c104 and
  c105 are loaded once per screen tile, predicated; the first tile's are used.
- GRAW 2's HUD clips with a depth mask that only color clears of the same EDRAM tiles reset (`RenderTargets::FillDepths`).
- In CPU runs the emulated renderer shows a black 3D world; native does not.

## Launcher

- `launcher/` (Rust, egui on Direct3D 12 through wgpu; chosen because the test machine had no OpenGL 2): Play, Graphics, Controls,
  Game files. Imports a disc image or title update (recognised by its files; free space checked; the reader, `x360/`, is
  shared with `cargo xtask extract` and lists the same files for both discs and updates), or
  uses a folder already extracted. Before starting a game it checks the SHA-1 of the executables and updates the port is
  made from. Writes `grawbox-keys.txt` and passes the settings as arguments. Layout: `programs/<game>/` (the port), `games/<game>/{game,user,cache}`, `settings.toml`.
- Real GPU (2026-12-01, clicks and keys sent by the test): the window and tabs draw, key capture and Defaults work,
  Choose a file imports GRAW 1's disc image and title update, and PLAY passes the SHA-1 check and starts the game
  (update applied). Not yet: drag and drop, GRAW 2's import, Saves, Report a problem. How players get the programs is
  not settled.

## Toolchain and tests

- Portable in the ignored `.tools/`: SDK 0.11.0, LLVM 22.1.8 (22 or newer is required), CMake 3.31.8, Ninja 1.13.1. Visual
  Studio 2026 C++ tools (full or Build Tools), Windows SDK 26100, and Rust for the launcher and the tools (`cargo xtask`:
  `build`, `check-commit`, `extract`, `fetch-fonts`, `fetch-native`, `live`, `make-recipes`, `match-functions`,
  `package-test`, `release`, `snapshot`; no Python or PowerShell).
- New clone: create `.git/private-words` (names, host names) and `.git/blocked-attribution` (attribution phrases), one
  entry per line, then `cargo xtask check-commit --install` for the hooks. Both files are untracked and required.
- `cargo xtask build graw1|graw2`; `cargo xtask live` runs a build step by step with presses and captures;
  `cargo xtask package-test` makes a private test folder, `cargo xtask snapshot` one from main. Saves make runs
  start near gameplay (GRAW 1 helicopter, GRAW 2 training).
- `GRAWBOX_NATIVE_PROMPT_DUMP=<folder>` writes small textures, to find button prompts.

## Next

Player tests of #55, #61, #65 and #73; what the occlusion query boxes feed (#7); the owner's call on #74. A playtest
with the stall sampler and threads lines (#34); the vertex shader rebuild for full recipes (#1); the
launcher's Report a problem button on a real install (#31).
