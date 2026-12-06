# Agent playtests

Automated runs that play the game through `cargo xtask live`: the tooling reads the game's memory (script states, the player's position, the view) and sends pad input through the autopilot driver (`tools/autopilot`). Plans in `tools/plans/` are step lists replayed by `cargo xtask live plan`. Anyone, person or agent, should be able to run and extend them from this page.

## Gameplay Notes

- **Aim out of cover:** at the edge of cover, facing out, hold LT to lean out and aim; RT shoots. The movement stick is not touched. Or whatever equivalent bindings are set for M&K.
- **Getting shot** shakes the screen and the weapon, blurs it and adds a red vignette. In training the instructor can also appear on the video com to say the hit would have been fatal, covering part of the screen. All of this gets in the way of captures and possibly of view readings.

## Running the training plan

```
cargo xtask live playtest --run-dir <run> --file tools/plans/graw1-training.txt --exe <graw1_campaign.exe> \
    --game-root <game folder> --entry Yeti_Final_Xenon.exe --cache-root <cache folder>
```

No save or profile is used: the game boots to the Campaign menu with Missions picked, A opens the Missions list with Training picked, and A starts training from its beginning. `playtest` starts the game, waits for it to draw, checks each of those two screens on a capture before its A, plays the plan and stops the game whatever happened. The plan ends at objective 6's heal instructions, about 8 to 9 minutes in (the heal is problem 9).

## Known problems (runs of 2026-12-04 and 2026-12-05, and playtest notes)

The plan reaches objective 6's heal instructions (run from the start, 2026-12-05, 504 s), but not yet the way a person plays:

1. **Stick flicking.** `turn`, the pitch probe and `lean-toward` send 0.15 to 1.2 s stick pushes over and over, because the autopilot driver cannot end a held line early (a zero doesn't override a held stick). Needed: a release line in the driver, then held-stick looking and LT-only leaning.
   **Fixed:** the driver takes `release <part>`; `turn`, `goto` and `lean-toward` hold the sticks and let go. The pitch probe is gone.
2. **Leaning out** is done with RB and movement-stick slides to the edge. It should be: reach the edge facing out, hold LT.
   **Fixed:** in cover, facing is set by RB (it shifts the player about 0.6 m towards the side it then faces), not by moving. `lean-toward` presses RB until the player faces the target side, then holds the stick to that edge; held at the edge the player leans over sideways (the tutorial's peek). The plan then holds LT alone to lean out and aim.
3. **The pitch direction is unreliable.** The probe said +1 in objective 2's cover and -1 for every aim in objective 6. In an earlier run its readings flipped push to push. Possibly from the screen shake while being shot (not confirmed).
   **Fixed:** the cause was the reading, not the stick. Pitch came from the up row's x, about the true pitch times cos(heading), so its sign turned past 90 degrees of heading. Measured at four headings: the camera matrix's second row is the view direction. The plan's pitches were converted.
4. **Takes fatal hits:** runs past the smoke objective, reloads the Zeus in the open, and fights objective 6 from the street.
5. **Objective 2's `fire-at` is slow:** two enemies took 8 shots and 32 s. The switch after 4 shots is the first enemy going down (read below 1 m), then the second. Firing at once while the aim is still on the target, a short burst a shot, cut it only to 9 shots and 28 s: not fixed. Not known yet: how many of the shots hit.
   **Better, not fixed:** captures at each shot showed every round hit: a trigger press fires one round (the ammo counter went down by one a press), and the enemy's health tag went 100%, 52%, 4%, down on the third. The time went on aiming again before nearly every round, with LT held. Now the shooting goes as a person does it: a look at the target from cover (LT up), LT, the reticle onto the head with LT held, 3 rounds, back into cover. In runs of 2026-12-05 objective 2 took 11.9, 24.3 and 20.5 s: one lean each enemy in the first, two in the others (hit, he drops to 1 to 1.6 m and is still up after the 3 rounds). A person drops these enemies with one hit; the plan doesn't yet. Captures after each round: aimed 0.1 m under the head the reticle sat on the upper chest, the hit took the enemy to 52%, he ducked behind the crates and the next round, at where he had stood, missed. Aimed at the head (as now), the first round still took him only to 52%; that run took 12.7 s, one lean each. The first boxes and the crate go the same way: the look first, then the peek, zoom or LT, then the reticle onto the target and the shot; the plan no longer holds LT before them.
6. **Waits passed on states that were already entered** (steps 37, 48, 146 of the plan): they prove nothing. Objective 1's peek now waits for `CoverSequence1_Aim`, which only the peek enters.
   **Fixed:** a wait step whose state was entered before it now fails, as an action step does. `watch STATE` earlier in the plan starts the wait there, for states entered while the steps before run: the enemy spawn timer, objective 2's completion, the truck stopping, the map's close prompt. In the run of 2026-12-04 all four entered after their watch.
7. **Blind timed presses and relying on screenshot for state** with no state check between them: grenade selection, the Bradley stop, entering the truck, the map panning, the Zeus shots. Needs a state check.
8. **Fallback blocks never run** (skipped in every recent run), so it isn't known whether they work.
9. **Objective 6 (heal) is not done.** Look at the downed teammate and press UP when the prompt to order a heal shows (a teammate heals him), or stand by him and press Y on the heal icon. `order-heal` and `heal-near` both aim at in random directions, not at the teammate: in the run of 2026-12-04 the teammate lay about 5 m away in plain view, the guess was a metre off him, and the step turned to other guesses and pressed UP at walls (move orders) instead of waiting on the prompt. Needed: find him hooking into the game logic to notify when the heal prompt on screen to detect it.
10. **The start-up** (wait for frames, two A presses) is on timers in `live playtest`, not checked against the game. Needs a state check to know the menu state. 
