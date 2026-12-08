# Releasing

Releases are built on the developer's machine with `cargo xtask release` and uploaded to GitHub with `gh`. CI cannot
make them: the programs are built from the owner's game files, which never leave that machine. CI
(`.github/workflows/launcher.yml`) only builds and tests the launcher.

## What a release holds

`GRAWBox-vX.Y.Z-windows-x64.zip` and its `.sha256`, a portable folder:

```
GRAWBox/
  GRAWBox.exe                      the launcher
  programs/graw1/, programs/graw2/ the built game programs, the native renderer, the ReXGlue runtime,
                                   the Visual C++ runtime, the default key files, and grawbox-recipes.bin
                                   when private/recipes/<game>.bin exists (cargo xtask make-recipes)
  LICENSE, README.md, OFL-Rajdhani.txt
```

Never game files: no executables or title updates of the games, no archives, no disc images, no keys. The script
refuses to zip anything else (step 4). The ReXGlue runtime DLLs come from `.tools/rexglue-grawbox/bin`, never from
the build folders, so a library copied there by hand for a test does not ship.

Asset names keep this pattern so update tools (Obtainium) can match them: `GRAWBox-v<version>-windows-x64.zip`.

## Before

1. `prod` is up to date with `main` through a pull request, it is checked out, and the tree is clean and pushed
   (the script checks the last two).
2. The owner's files are extracted to `private/graw1/` and `private/graw2/` (`disc/`, `update/`), as for
   `cargo xtask build`.
3. `gh auth status` shows a login that can create releases on the repository.
4. Release notes in `private/release/notes-vX.Y.Z.md`: what changed since the last release, known issues
   (docs/STATUS.md), and how to start (unzip, run GRAWBox.exe, add your own disc image and title update).

## Build, check, publish

```
# Build and zip only: private/release/vX.Y.Z/
cargo xtask release X.Y.Z --sdk-source <rexglue-sdk clone>
# Smoke test the zip: unzip into a new folder, run GRAWBox.exe, set up both games, start each.
# Then tag, push the tag and upload (the build is reused):
cargo xtask release X.Y.Z --skip-build --publish --notes private/release/notes-vX.Y.Z.md
```

`--prerelease` marks it a pre-release; Obtainium skips those unless told otherwise, so normal releases leave it off.

The `<rexglue-sdk clone>` is ReXGlue v0.11.0 with `patches/` applied (patches/README.md says where each goes); the native renderer builds against its
`thirdparty/`. The programs link against `.tools/rexglue-grawbox`, the same source installed.

## Versions

`MAJOR.MINOR.PATCH`, tags `vX.Y.Z`. 0.x while the campaigns are not fully playable. PATCH for fixes, MINOR for
features. A tag is never moved: a broken release gets a new version.

## After

Add the release to docs/STATUS.md (version, date, commit).
