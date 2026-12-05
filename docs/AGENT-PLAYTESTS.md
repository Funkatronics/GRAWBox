# Agent playtests

Automated runs that play the game through `cargo xtask live`: the tooling reads the game's memory (script states, the player's position, the view) and sends pad input through the autopilot driver (`tools/autopilot`). Plans in `tools/plans/` are step lists replayed by `cargo xtask live plan`. Anyone, person or agent, should be able to run and extend them from this page.

## How the game is played (GRAW 1, pad)

- **Aim out of cover:** at the edge of cover, facing out, hold LT to lean out and aim; RT shoots. The movement stick is not touched.
- **Getting shot** shakes the screen and the weapon, blurs it and adds a red vignette. In training the instructor can also appear on the video com to say the hit would have been fatal, covering part of the screen. All of this gets in the way of captures and possibly of view readings.

## Running the training plan

`--user-root` is a folder of the player's own GRAW 1 profile and saves; it is copied into the run folder. Which save it holds and which screens the start-up presses go through are not written down yet (problem 11).

```
cargo xtask live playtest --run-dir <run> --file tools/plans/graw1-training.txt --exe <graw1_campaign.exe> \
    --game-root <game folder> --entry Yeti_Final_Xenon.exe --user-root <save folder> --cache-root <cache folder>
```

`playtest` starts the game, waits for it to draw, presses A twice 3 s apart after 20 s, plays the plan and stops
the game whatever happened. The plan ends at objective 6's heal instructions, about 9 minutes in
(the heal is problem 10).

## Known problems (runs of 2026-12-04, and the owner's playtest notes)

The plan reaches objective 6's heal instructions (run from the start, 2026-12-04, 521 s), but not yet the way a person plays:

1. **Stick flicking.** `turn`, the pitch probe and `lean-toward` send 0.15 to 1.2 s stick pushes over and over, because the autopilot driver cannot end a held line early (a zero doesn't override a held stick). Needed: a release line in the driver, then held-stick looking and LT-only leaning.
   **Fixed:** the driver takes `release <part>`; `turn`, `goto` and `lean-toward` hold the sticks and let go. The pitch probe is gone.
2. **Leaning out** is done with RB and movement-stick slides to the edge. It should be: reach the edge facing out, hold LT.
   **Fixed:** in cover, facing is set by RB (it shifts the player about 0.6 m towards the side it then faces), not by moving. `lean-toward` presses RB until the player faces the target side, then holds the stick to that edge; held at the edge the player leans over sideways (the tutorial's peek). The plan then holds LT alone to lean out and aim.
3. **The pitch direction is unreliable.** The probe said +1 in objective 2's cover and -1 for every aim in objective 6. In an earlier run its readings flipped push to push. Possibly from the screen shake while being shot (not confirmed).
   **Fixed:** the cause was the reading, not the stick. Pitch came from the up row's x, about the true pitch times cos(heading), so its sign turned past 90 degrees of heading. Measured at four headings: the camera matrix's second row is the view direction. The plan's pitches were converted.
4. **Takes fatal hits:** runs past the smoke objective, reloads the Zeus in the open, and fights objective 6 from the street.
5. **Objective 6 fight:** the squad was ordered onto one enemy and the player shot at another about 20 m away. 5 shots, nothing died in 30 s, and the step timed out. It isn't known whether the player or the squad got the kills.
6. **Objective 2's `fire-at` switched targets** after 4 shots and took 32 s.
7. **Waits passed on states that were already entered** (steps 37, 48, 146 of the plan): they prove nothing. Objective 1's peek now waits for `CoverSequence1_Aim`, which only the peek enters.
8. **Blind timed presses** with no state check between them: grenade selection, the Bradley stop, entering the truck, the map panning, the Zeus shots.
9. **Fallback blocks never run** (skipped in every recent run), so it isn't known whether they work.
10. **Objective 6 (heal) is not done.** The owner's ways: look at the downed teammate and press UP when the prompt to order a heal shows (a teammate heals him), or stand by him and press Y on the heal icon. `order-heal` and `heal-near` both aim at bodies guessed from memory positions, not at the teammate: in the run of 2026-12-04 the teammate lay about 5 m away in plain view, the guess was a metre off him, and the step turned to other guesses and pressed UP at walls (move orders) instead of waiting on the prompt. Needed: find him by the prompt on screen (turn slowly, stop when it shows, UP once, hold still) and a picture of that prompt to detect it.
11. **The start-up** (wait for frames, two A presses) is on timers in `live playtest`, not checked against the game.
12. Code comments in `xtask/src/live.rs` cite private run folders that only exist on one machine.
   **Fixed:** the citations are gone from the code and the plan.
