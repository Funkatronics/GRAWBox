# Agent playtests

Repeatable playthroughs that an agent (or CI-like script) runs without looking at screenshots to decide what
to do, and without model calls once a plan exists. First target: GRAW 1's training, then GRAW 2's.

## Design

Three layers, each usable on its own:

1. **State, read from the game's memory.** `cargo xtask live` opens the running game's memory (the SDK logs
   where guest memory is mapped) and reads it: no game change, no rebuild. Progress comes from the mission
   scripts themselves (below), not from captures.
2. **Actions as small controllers.** A step is a verb with a goal, run in a loop against state until the goal
   holds: go to a point (turn towards it, walk, re-aim as the position changes), take cover, peek, aim at a
   point, fire, press a button sequence. Timing differences don't matter, because each loop checks where the
   player is now.
3. **Plans.** A plan is a list of steps, each ending when a named script state has been entered, with a time
   limit. Example for the start of training:

   ```
   goto  -57.6 10.6          until [BTZ_Tuto_Obj_1][Trigger_Obj1_Cover1_Enter]
   cover                     until [BTZ_Tuto_Obj_1][CoverSequence1_Peek]
   ```

   A plan is written once from a completed run: every time a state is entered, the run records where the
   player was and what was being done, and those become the steps. Replays then need no model calls. When a
   step times out, the run stops there with the state list and a capture, which is where a person or an agent
   looks.

Raw input recordings are not used: they drift off course as soon as timing differs.

## What the game gives us (GRAW 1 campaign)

The campaign is Ubisoft Paris's Yeti engine (`Yeti_Final_Xenon.exe`, `Yeti.big`). Its mission scripts are
compiled into `Yeti.big`; the `.mis` XML scripts on the disc (`TeleportActor`, `DeclareMissionComplete`, ...)
are the multiplayer and co-op program's (`default.xex`), not the campaign's. The campaign executable has
almost no script names in it.

- **Script states.** Each block of a campaign script opens with a trace operation (`E00D0F1C` once
  converted) whose text is `[Script][State] comment`, e.g. `[BTZ_Tuto_Obj_1][CoverSequence1_Peek]` and a
  comment. Scripts are loaded as stored, in little-endian words; the engine converts a
  block to big-endian the first time it runs it. So a block whose text reads forwards has been entered, one
  with each 4 bytes reversed has not. `cargo xtask live states` lists them; `live wait --state <regex>` waits
  for one. Checked in training: 181 tutorial states found, and `Cover_Sequence_1` turned entered as the
  tutorial moved on to it. A state that runs again is not seen again: this tells what has happened, which is
  what a plan needs.
- **Training's scripts:** `BTZ_Tuto_Init`, `BTZ_Tuto_Obj_1` to `_8` (cover and peek, climb and ambush, intel
  map and grenades and drop point, Ghost Truck, team orders, fight and heal, ground support, secure the area),
  `BTZ_Tuto_EnemySpawn`, `BTZ_Tuto_Teleport` (puts the player back when they stray), `BTZ_Tuto_BonusMode`. The
  last state is `[BTZ_Tuto_Obj_8][Training_End]`.
- **Start at any objective.** `BTZ_Tuto_Init` reads a script variable `ctDebug`: 1 to 8 start at that
  objective, 101 and up walk the map freely. Not found in memory yet; finding it would let a plan test one
  objective without playing the ones before.
- **Player position.** A transform (3x3 rotation, then x, y, z; z up) of the player, found by walking and
  narrowing with `live scan`. In one run it was at `0x4012651C`, in an object at `0x40126340`; a table in the
  image's data at `0x82653E3C` points into it. Not yet checked across runs; a plan must not use a heap
  address until it is.
- **Objective.** The HUD's yellow marker and its distance read-out come from the objective's position. Not
  found yet; it is what "go to the objective" steps need.

GRAW 2's `Yeti.big` has the | `live scan --float V / --range a:b [--within F --compare less|greater|same|changed]` | find floats and narrow them as the game changes |
| `live scan --word a:b` | find words in a range (pointers into an object) | trace texts (`[M00TA_WORKSHOP1][...]` for its training, `M00TA_DEBUG`,
`M00TA_NARRCOM_BUTTONS`). Whether its loading converts blocks the | `live scan --float V / --range a:b [--within F --compare less|greater|same|changed]` | find floats and narrow them as the game changes |
| `live scan --word a:b` | find words in a range (pointers into an object) | way is not checked.

## Tools

| Command | What it does |
|---|---|
| `live peek --address A [--length N] [--out F]` | read guest memory (hex, or a file) |
| `live poke --address A --bytes HEX` | write guest memory |
| `live scan --float V / --range a:b [--within F --compare less\|greater\|same\|changed]` | find floats and narrow them as the game changes |
| `live scan --word a:b [--out F]` | find words in a range (pointers into an object) |
| `live states [--pattern R]` | the script states and whether they were entered |
| `live wait --state R` | wait until a matching state is entered |
| `image-strings <image>` | strings of a dumped image (`live peek --address 0x82000000 --out`) by address |

Dumps, captures and scans hold game content: keep them in untracked run folders.

## Next

1. The objective's position, the player's facing, and a stable way to find the player (pointer path or
   pattern) that holds across runs.
2. The action controllers (`goto`, `face`, `cover`, `aim`, `fire`, button sequences) and the plan runner, in
   `cargo xtask`.
3. Record a full training run into a plan; replay it and check it reaches `Training_End`.
4. `ctDebug` to start at an objective.
5. GRAW 2's training.
