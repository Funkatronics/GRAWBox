# Decisions

- **2026-11-24, distribution:** follow COGBox. Releases ship prebuilt recompiled programs with no
  game data; players supply their own disc copy and title update. Generated code and game files
  are never committed. (Prebuilt programs do contain translated game code; accepted by the owner.)
- **2026-11-24, license:** MIT. No GPL code is
  copied or linked. GPL projects are not sources for code; check every dependency before use.
- **2026-11-24, testing:** automated checks rendered on the CPU first; a real GPU for
  renderer work; full play-tests by hand on real hardware.
- **2026-11-24, base (preference, not a hard rule):** target the title-updated executables and start
  from ReXGlue SDK 0.11. Change either if evidence shows a better route; record why.
- **2026-11-24, hard rules:** only the end goal and legal compliance on game files are fixed.
- **2026-11-24, no fork:** clean repository, not a fork of graw360-recomp. Copy its MIT parts with
  attribution; leave its GPL directory out; bring over upstream fixes by hand.
- **2026-11-24, priority (guide; code complexity decides):** GRAW 1 campaign on Windows, GRAW 2
  campaign on Windows, both campaigns on Android, then co-op and the rest.
- **2026-11-24, first milestone:** boot the GRAW 1 campaign on SDK 0.11 with the emulated GPU, then
  estimate porting graw360's native renderer; fall back to the older SDK build if too costly.
- **2026-11-24, repository:** public, named GRAWBox, all of `docs/` published. Short one-line commit messages. Local
  commits at milestones; pushes need the owner's approval. `cargo xtask check-commit` runs on each commit.
- **2026-11-24, launcher language:** the owner prefers Rust. To be settled when the Windows launcher starts.
- **2026-11-24, issues:** bugs go in GitHub issues. Screenshots showing only the game, with no desktop, are allowed
  there. No images in the repository itself.
- **2026-11-24, feature order:** first get everything working, including visual bugs that are always present (the
  horizontal line, ghosting). Then mouse and keyboard and/or button remapping, with correct in-game button prompts.
- **2026-11-24, native renderer:** its own library with a C interface, built against the SDK version it was written for,
  instead of porting it to 0.11 or moving the games back. The emulated renderer stays, and stays the default until the
  native one has been tested on a real GPU.
- **2026-11-25, branches:** work may go to a branch and be pushed there without asking; `main` still needs the owner's approval.
- **2026-11-25, haze:** on by default, as the games ask for it, with a setting to turn it off. Owner's choice.
- **2026-11-25, Rust:** the owner approved installing rustup with the stable MSVC toolchain for the launcher.
- **2026-11-25, haze fix:** the owner asked for the haze fixed rather than removed. `fixed` is the default; `original` and
  `off` stay selectable. Ambient occlusion and sharpening are off by default.
- **2026-11-25, haze motion:** the owner chose variant 3 (random drift) as the default; 5 and 6 also liked in some scenes.
- **2026-11-25, native renderer:** merged and the default, after real GPU tests of both games. Owner's decision.
- **2026-11-25, order:** launcher next. Hitches and bugs seen once wait until the games can be run properly for tests.
- **2026-11-25, launcher:** Rust with egui/eframe on wgpu (Direct3D 12 on Windows, Vulkan later on Linux), rfd, serde, toml.
  Crate licenses checked; all permissive (self_cell taken under Apache-2.0). Windows only for now.
- **2026-11-25, releases:** releases ship the built programs, as other recompiled ports do, with the launcher. Game files,
  assets, title updates and keys never ship; translated source is never committed. Owner's rule from the start.
- **2026-11-30, tooling:** project tools move to `cargo xtask` (Rust, already needed for the launcher). Python and
  PowerShell are gone (issue #67). The launcher, the disc and title update reader (`x360/`) and `xtask/` share one
  workspace. Since 2026-12-01 the SDK build needs no Python either: `patches/glslang-f4f1d8a3-no-python.patch`
  does in CMake what glslang's `build_info.py` did.

## Releases are built locally

Releases are built on the developer's machine with cargo xtask release and uploaded with gh (docs/RELEASING.md), not by
CI: the programs are built from the owner's game files, which stay on that machine. CI builds and tests the launcher only.
A private repository with the files for CI can replace this later.

## Pull requests, main and prod

Every change goes through a pull request into `main`, reviewed and squash-merged. `prod` holds
tested code: a release is a pull request from `main` into `prod` (a merge commit, so the two stay in step), tagged on
`prod`. Both branches are protected. Builds from `main` between releases are pre-releases. Open work is tracked in
GitHub issues.

## Shader recipes

First-run shader stutter is handled like COGBox does for Gears: recipes recorded in playtests name the pipelines a game
needs, and the shaders come from the player's own `NewYetiShadersX360.sdf` at start-up. A recipe holds shader hashes,
translation variants and render state. Drawn shaders that the SDK patched when bound (vertex fetches, texture fetch
fields) are stored as the disc entry's index and, per changed dword, the XOR with the player's copy: only the bits of
the fields set at bind, never instruction words. Every rebuilt shader is checked against its recorded hash. Recipe
files are kept out of the repository (`private/recipes/`); whether releases ship them is the owner's call, and
`cargo xtask release` includes them only when they are there.
- **2026-12-01, agent playtests (#87):** test runs read what the game is doing from its memory (script states, the
  player's position, the view), not from captures, and play by steps that end on a script state. Plans are written from
  a completed run and replay without model calls; raw input recordings are not used. GRAW 1's campaign scripts are the
  Yeti engine's, compiled in `Yeti.big`; the `.mis` scripts on the disc are the multiplayer program's.
- **2026-12-04, project knowledge lives in the repo:** what is learnt about the games, the tests and how to play
  them goes into tracked docs (`docs/AGENT-PLAYTESTS.md`, `tools/plans/`), never only into one agent's private
  notes. People and agents from any provider must be able to pick the work up.
- **2026-12-06, agent playtest steps wait on the game:** a step that acts waits on something read from the game
  (a script state, a HUD node, the player or the view) rather than a fixed time, and fails saying what it read.
  Captures only where nothing in memory has been found yet (the tactical map). `settle` steps remain where nothing
  to wait on is known: nine in the training plan, 1 to 5 s each. Fallback blocks are tested by skipping the
  first try (`--skip`), not trusted because they parse.
